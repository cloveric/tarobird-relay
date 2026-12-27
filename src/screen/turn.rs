use super::{stun::*, *};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::rand::SecureRandom;

pub(super) struct Output {
    pub(super) addr: SocketAddrV4,
    pub(super) data: Vec<u8>,
    pub(super) usage: Option<(u16, usize)>,
}
impl Output {
    fn response(addr: SocketAddrV4, data: Vec<u8>) -> Self {
        Self {
            addr,
            data,
            usage: None,
        }
    }
}
impl Table {
    // Address-bound, short lived, stateless TURN challenge. Monotonic time
    // avoids extending credentials when the system clock changes.
    fn nonce(&self, addr: SocketAddrV4, window: u64) -> String {
        let mut ctx = hmac::Context::with_key(&self.nonce_key);
        ctx.update(&addr.ip().octets());
        ctx.update(&addr.port().to_be_bytes());
        ctx.update(&window.to_be_bytes());
        URL_SAFE_NO_PAD.encode(ctx.sign().as_ref())
    }
    fn challenge(
        &self,
        addr: SocketAddrV4,
        req: &Request,
        window: u64,
        key: Option<&hmac::Key>,
    ) -> Option<Output> {
        let error: &[u8] = if key.is_some() {
            b"\0\0\x04\x26Stale Nonce"
        } else {
            b"\0\0\x04\x01Unauthorized"
        };
        let nonce = self.nonce(addr, window);
        Some(Output::response(
            addr,
            encode(
                req.kind | 0x110,
                req.tx,
                &[
                    (ERROR, error),
                    (stun::REALM, super::REALM),
                    (NONCE, nonce.as_bytes()),
                ],
                key,
            ),
        ))
    }
    pub(super) fn receive(
        &mut self,
        data: &[u8],
        addr: SocketAddrV4,
        now: Instant,
    ) -> Option<Output> {
        if !(4..=MAX_PACKET).contains(&data.len()) {
            return None;
        }
        let current = self.remotes.get(&addr).copied();
        if data[0] & 0xc0 == 0x40 {
            let (id, i) = current?;
            let alloc = self.pairs.get(&id)?.ends[i].allocation.as_ref()?;
            let size = number(&data[2..]) as usize;
            if alloc.channel != Some(number(data))
                || size == 0
                || !(size..=size + 3).contains(&(data.len() - 4))
            {
                return None;
            }
            return self.forward((id, i), &data[4..4 + size], now);
        }
        let req = Request::parse(data)?;
        let advertised = address(self.addr);
        match req.kind {
            BINDING => {
                return self
                    .bindings
                    .allow(addr, now)
                    .then(|| Output::response(addr, req.reply(&[(MAPPED, &address(addr))], None)));
            }
            SEND => {
                if req.get(PEER)? != advertised {
                    return None;
                }
                return self.forward(current?, req.get(DATA)?, now);
            }
            ALLOCATE | REFRESH | PERMISSION | CHANNEL_BIND => (),
            _ => return None,
        }
        let window = now.duration_since(self.start).as_secs() / 30;
        let candidate = req
            .get(USERNAME)
            .and_then(|b| std::str::from_utf8(b).ok())
            .and_then(|name| self.users.get(name))
            .copied()
            .filter(|&(id, i)| {
                let pair = &self.pairs[&id];
                pair.until > now
                    && req.get(stun::REALM) == Some(super::REALM)
                    && req.authenticated(&pair.ends[i].key)
            });
        let Some((id, i)) = candidate else {
            if !self.challenges.allow(addr, now) {
                return None;
            }
            return self.challenge(addr, &req, window, None);
        };
        let valid = req.get(NONCE).is_some_and(|n| {
            [window, window.saturating_sub(1)]
                .into_iter()
                .any(|w| n == self.nonce(addr, w).as_bytes())
        });
        if !valid {
            // Only an authenticated request can spend this Host's allowance.
            let pair = &self.pairs[&id];
            if !self.quotas.get_mut(&pair.owner.0)?.stale.take(1, now) {
                return None;
            }
            return self.challenge(addr, &req, window, Some(&pair.ends[i].key));
        }
        let end = &mut self.pairs.get_mut(&id)?.ends[i];
        let key = &end.key;
        let error = |msg: &[u8]| {
            Some(Output::response(
                addr,
                encode(req.kind | 0x110, req.tx, &[(ERROR, msg)], Some(key)),
            ))
        };
        let reply =
            |attrs: &[(u16, &[u8])]| Some(Output::response(addr, req.reply(attrs, Some(key))));
        let mismatch = b"\0\0\x04\x25Allocation Mismatch";
        let lifetime = (TTL.as_secs() as u32).to_be_bytes();
        if req.kind == ALLOCATE {
            if req.get(TRANSPORT) != Some(&[17, 0, 0, 0]) {
                return error(b"\0\0\x04\x2aUnsupported Transport");
            }
            match &mut end.allocation {
                Some(a) if current == candidate && a.tx == req.tx && a.until > now => {
                    a.until = now + TTL;
                }
                None if current.is_none() => {
                    end.allocation = Some(Allocation {
                        addr,
                        tx: req.tx,
                        until: now + TTL,
                        permission: now,
                        channel: None,
                    });
                    self.remotes.insert(addr, (id, i));
                }
                _ => return error(mismatch),
            }
            return reply(&[
                (RELAYED, &advertised),
                (MAPPED, &address(addr)),
                (LIFETIME, &lifetime),
            ]);
        }
        let Some(a) = end
            .allocation
            .as_mut()
            .filter(|a| current == candidate && a.addr == addr && a.until > now)
        else {
            return error(mismatch);
        };
        if req.kind == REFRESH {
            if let Some(raw) = req.get(LIFETIME) {
                if raw.len() != 4 {
                    return error(b"\0\0\x04\0Invalid Lifetime");
                }
                if raw == [0; 4] {
                    end.allocation = None;
                    self.remotes.remove(&addr);
                    return reply(&[(LIFETIME, &[0; 4])]);
                }
            }
            a.until = now + TTL;
            return reply(&[(LIFETIME, &lifetime)]);
        }
        if req.get(PEER) != Some(&advertised) {
            return error(b"\0\0\x04\x03Forbidden Peer");
        }
        if req.kind == CHANNEL_BIND {
            let chan = req
                .get(CHANNEL)
                .filter(|b| b.len() == 4)
                .map(number)
                .unwrap_or(0);
            if !(0x4000..=0x4fff).contains(&chan) || a.channel.is_some_and(|old| old != chan) {
                return error(b"\0\0\x04\0Invalid Channel");
            }
            a.channel = Some(chan);
        }
        a.permission = now + Duration::from_secs(300);
        reply(&[])
    }

    fn forward(&mut self, (id, i): End, bytes: &[u8], now: Instant) -> Option<Output> {
        let pair = self.pairs.get(&id)?;
        if bytes.is_empty() || pair.until <= now {
            return None;
        }
        for slot in &pair.ends {
            let a = slot.allocation.as_ref()?;
            if a.until <= now || a.permission <= now {
                return None;
            }
        }
        let to = pair.ends[1 - i].allocation.as_ref()?;
        let port = pair.owner.0;
        let q = self.quotas.get_mut(&port)?;
        if !q.budget.take(bytes.len(), now) {
            q.drops = q.drops.saturating_add(1);
            return None;
        }
        let data = if let Some(channel) = to.channel {
            let mut out = Vec::with_capacity(4 + bytes.len());
            out.extend(channel.to_be_bytes());
            out.extend((bytes.len() as u16).to_be_bytes());
            out.extend_from_slice(bytes);
            out
        } else {
            let mut tx = [0; 12];
            SystemRandom::new().fill(&mut tx).ok()?;
            encode(
                DATA_INDICATION,
                tx,
                &[(PEER, &address(self.addr)), (DATA, bytes)],
                None,
            )
        };
        Some(Output {
            addr: to.addr,
            data,
            usage: Some((port, bytes.len())),
        })
    }
}
