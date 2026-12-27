// A screen lease belongs to one authenticated, live control generation.
// No media data or peer-chosen target is ever put on the control stream.
mod stun;
mod turn;
use crate::config::ScreenConfig;
use anyhow::{Result, ensure};
use md5::{Digest, Md5};
use ring::{hmac, rand::SystemRandom};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    hash::{BuildHasher, RandomState},
    net::SocketAddrV4,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::net::UdpSocket;
use uuid::Uuid;

const REALM: &[u8] = b"tarobird-screen";
const TTL: Duration = Duration::from_secs(90);
const MAX_PACKET: usize = 1600;
type End = (Uuid, usize);

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Owner(u16, Uuid);
impl Owner {
    pub fn new(port: u16) -> Self {
        Self(port, Uuid::new_v4())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Peer {
    username: String,
    credential: String,
}
impl Peer {
    fn valid(&self) -> bool {
        fn token(t: &str, n: usize) -> bool {
            t.len() == n
                && t.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        }
        token(&self.username, 24) && token(&self.credential, 32)
    }
    fn into_slot(self) -> Slot {
        // TURN long-term credential format required by WebRTC. These are
        // short-lived random secrets, distinct from all device credentials.
        let key = Md5::new()
            .chain_update(self.username.as_bytes())
            .chain_update(b":")
            .chain_update(REALM)
            .chain_update(b":")
            .chain_update(self.credential.as_bytes())
            .finalize();
        Slot {
            user: self.username,
            key: hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, &key),
            allocation: None,
        }
    }
}
#[derive(Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
enum Command {
    #[serde(rename = "screen-udp-allocate")]
    Allocate {
        id: Uuid,
        sender: Peer,
        viewer: Peer,
    },
    #[serde(rename = "screen-udp-keep")]
    Keep { id: Uuid },
    #[serde(rename = "screen-udp-release")]
    Release { id: Uuid },
}
struct Allocation {
    addr: SocketAddrV4,
    tx: [u8; 12],
    until: Instant,
    permission: Instant,
    channel: Option<u16>,
}
struct Slot {
    user: String,
    key: hmac::Key,
    allocation: Option<Allocation>,
}
struct Pair {
    owner: Owner,
    until: Instant,
    ends: [Slot; 2],
}
struct Quota {
    bytes: u64,
    drops: u64,
    budget: Bucket,
    stale: Bucket,
}
struct Bucket {
    left: f64,
    rate: f64,
    cap: f64,
    at: Instant,
}
impl Bucket {
    fn new(rate: f64, cap: f64, now: Instant) -> Self {
        Self {
            left: cap,
            rate,
            cap,
            at: now,
        }
    }
    fn take(&mut self, n: usize, now: Instant) -> bool {
        self.left = (self.left + now.saturating_duration_since(self.at).as_secs_f64() * self.rate)
            .min(self.cap);
        self.at = now;
        if self.left < n as f64 {
            return false;
        }
        self.left -= n as f64;
        true
    }
}
// Independent limits for discovery and authentication. Fixed-size
// per-source buckets bound memory without keeping a list of IP addresses.
struct ReplyBudget {
    total: Bucket,
    sources: Box<[Bucket]>,
    hash: RandomState,
}
impl ReplyBudget {
    fn new(rate: u16, now: Instant) -> Self {
        let rate = f64::from(rate);
        Self {
            total: Bucket::new(rate, rate * 2., now),
            sources: (0..4096).map(|_| Bucket::new(40., 80., now)).collect(),
            hash: RandomState::new(),
        }
    }
    fn allow(&mut self, addr: SocketAddrV4, now: Instant) -> bool {
        let index = self.hash.hash_one(addr.ip()) as usize % self.sources.len();
        self.sources[index].take(1, now) && self.total.take(1, now)
    }
}
struct Table {
    pairs: HashMap<Uuid, Pair>,
    users: HashMap<String, End>,
    remotes: HashMap<SocketAddrV4, End>,
    quotas: HashMap<u16, Quota>,
    bytes_per_sec: f64,
    bindings: ReplyBudget,
    challenges: ReplyBudget,
    start: Instant,
    nonce_key: hmac::Key,
    addr: SocketAddrV4,
}
impl Table {
    fn new(addr: SocketAddrV4, mbps: f64, rate: u16) -> Self {
        let start = Instant::now();
        let nonce_key =
            hmac::Key::generate(hmac::HMAC_SHA256, &SystemRandom::new()).expect("system entropy");
        Self {
            pairs: HashMap::new(),
            users: HashMap::new(),
            remotes: HashMap::new(),
            quotas: HashMap::new(),
            bytes_per_sec: mbps * 125_000.0,
            bindings: ReplyBudget::new(rate, start),
            challenges: ReplyBudget::new(rate, start),
            start,
            nonce_key,
            addr,
        }
    }
    fn count(&self, port: u16) -> usize {
        self.pairs.values().filter(|p| p.owner.0 == port).count()
    }
    fn register(&mut self, owner: Owner, id: Uuid, peers: [Peer; 2], now: Instant) -> bool {
        self.sweep(now);
        if self.pairs.len() >= 128
            || self.count(owner.0) >= 4
            || self.pairs.contains_key(&id)
            || peers[0].username == peers[1].username
            || peers
                .iter()
                .any(|peer| !peer.valid() || self.users.contains_key(&peer.username))
        {
            return false;
        }
        self.quotas.entry(owner.0).or_insert_with(|| Quota {
            bytes: 0,
            drops: 0,
            budget: Bucket::new(self.bytes_per_sec, self.bytes_per_sec / 2., now),
            stale: Bucket::new(40., 80., now),
        });
        let ends = peers.map(Peer::into_slot);
        for (i, end) in ends.iter().enumerate() {
            self.users.insert(end.user.clone(), (id, i));
        }
        self.pairs.insert(
            id,
            Pair {
                owner,
                until: now + TTL,
                ends,
            },
        );
        true
    }
    fn clear(&mut self, id: Uuid) {
        if let Some(pair) = self.pairs.remove(&id) {
            for slot in pair.ends {
                self.users.remove(&slot.user);
                if let Some(a) = slot.allocation {
                    self.remotes.remove(&a.addr);
                }
            }
        }
    }
    fn sweep(&mut self, now: Instant) {
        let mut expired = Vec::new();
        for (&id, pair) in &mut self.pairs {
            if pair.until <= now {
                expired.push(id);
                continue;
            }
            for slot in &mut pair.ends {
                if let Some(a) = slot.allocation.take_if(|a| a.until <= now) {
                    self.remotes.remove(&a.addr);
                }
            }
        }
        for id in expired {
            self.clear(id);
        }
    }
}
pub struct Screen {
    advertised: SocketAddrV4,
    table: Mutex<Table>,
}
impl Screen {
    pub fn new(cfg: &ScreenConfig, port: u16) -> Arc<Self> {
        let advertised = SocketAddrV4::new(cfg.address, port);
        Arc::new(Self {
            advertised,
            table: Mutex::new(Table::new(
                advertised,
                cfg.max_host_bitrate_mbps,
                cfg.max_replies_per_second,
            )),
        })
    }
    pub fn ready(&self) -> Value {
        json!({"type":"screen-udp-ready","address":self.advertised.ip(),"port":self.advertised.port()})
    }
    pub fn control(&self, owner: Owner, frame: Value) -> Result<Option<Value>> {
        let raw_id = frame
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| s.len() == 36)
            .ok_or_else(|| anyhow::anyhow!("invalid screen lease id"))?
            .to_owned();
        let cmd: Command = serde_json::from_value(frame)?;
        let mut state = self.table.lock().unwrap();
        let now = Instant::now();
        match cmd {
            Command::Allocate { id, sender, viewer } => {
                ensure!(
                    sender.valid() && viewer.valid(),
                    "invalid screen credentials"
                );
                let accepted = state.register(owner, id, [sender, viewer], now);
                return Ok(Some(
                    json!({"type":"screen-udp-reply","id":raw_id,"accepted":accepted}),
                ));
            }
            Command::Keep { id } => {
                if let Some(pair) = state.pairs.get_mut(&id)
                    && pair.owner == owner
                    && pair.until > now
                {
                    pair.until = now + TTL;
                }
            }
            Command::Release { id } => {
                if state.pairs.get(&id).is_some_and(|p| p.owner == owner) {
                    state.clear(id);
                }
            }
        }
        Ok(None)
    }
    pub fn disconnect(&self, owner: Owner) {
        let mut state = self.table.lock().unwrap();
        let ids = state
            .pairs
            .iter()
            .filter_map(|(&id, p)| (p.owner == owner).then_some(id))
            .collect::<Vec<_>>();
        for id in ids {
            state.clear(id);
        }
    }
    pub fn usage(&self, port: u16) -> (u64, u64, usize) {
        let state = self.table.lock().unwrap();
        state
            .quotas
            .get(&port)
            .map_or((0, 0, 0), |q| (q.bytes, q.drops, state.count(port)))
    }
    pub async fn run(self: Arc<Self>, socket: UdpSocket) {
        let mut packet = [0u8; MAX_PACKET + 1];
        let mut timer = tokio::time::interval(Duration::from_secs(1));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _=timer.tick()=>self.table.lock().unwrap().sweep(Instant::now()),
                result=socket.recv_from(&mut packet)=>{
                    match result{
                        Ok((n,std::net::SocketAddr::V4(remote))) if (4..=MAX_PACKET).contains(&n) && remote.port()!=0 =>{
                            let mut state=self.table.lock().unwrap();
                            if let Some(out)=state.receive(&packet[..n],remote,Instant::now()){
                                // No unbounded send queue and no blocking on a slow peer.
                                let ok=socket.try_send_to(&out.data,out.addr.into()).is_ok();
                                if let Some((port,n))=out.usage && let Some(q)=state.quotas.get_mut(&port) {
                                    if ok {q.bytes=q.bytes.saturating_add(n as u64);} else {q.drops=q.drops.saturating_add(1);}
                                }
                            }
                        },
                        Err(_)=>tokio::time::sleep(Duration::from_millis(5)).await,
                        _=>{}
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn grant(id: Uuid) -> Value {
        let peer = || json!({"username": &Uuid::new_v4().simple().to_string()[..24], "credential":Uuid::new_v4().simple().to_string()});
        json!({"type":"screen-udp-allocate","id":id,"sender":peer(),"viewer":peer()})
    }
    #[test]
    fn grants_and_release_are_scoped_to_one_generation_and_expire() {
        let cfg = serde_json::from_value(json!({"address":"127.0.0.1"})).unwrap();
        let screen = Screen::new(&cfg, 7443);
        let a = Owner::new(443);
        let b = Owner::new(8443);
        let old = Owner::new(443);
        let id = Uuid::new_v4();
        let first = grant(id);
        for owner in [a, b, old] {
            assert_eq!(
                screen.control(owner, first.clone()).unwrap().unwrap()["accepted"],
                owner == a
            );
        }
        let deadline = screen.table.lock().unwrap().pairs[&id].until;
        for owner in [old, b] {
            for kind in ["screen-udp-keep", "screen-udp-release"] {
                screen.control(owner, json!({"type":kind,"id":id})).unwrap();
            }
            screen.disconnect(owner);
            assert_eq!(screen.table.lock().unwrap().pairs[&id].until, deadline);
        }
        let mut table = screen.table.lock().unwrap();
        table.sweep(deadline);
        assert!(table.users.is_empty() && table.pairs.is_empty());
        drop(table);
        assert_eq!(screen.control(b, first).unwrap().unwrap()["accepted"], true);
        screen.disconnect(a);
        assert_eq!(screen.usage(8443).2, 1);
        screen.disconnect(b);
        assert_eq!(screen.usage(8443).2, 0);
    }
    #[test]
    fn authenticated_refresh_is_isolated_between_hosts() {
        let cfg = serde_json::from_value(json!({"address":"127.0.0.1"})).unwrap();
        let screen = Screen::new(&cfg, 7443);
        let [a, b] = [443, 8443].map(|port| {
            let id = Uuid::new_v4();
            screen.control(Owner::new(port), grant(id)).unwrap();
            id
        });
        let mut t = screen.table.lock().unwrap();
        let now = Instant::now();
        let addr = "127.0.0.1:3210".parse().unwrap();
        let other = "127.0.0.1:3211".parse().unwrap();
        let request = |table: &Table, id, kind, nonce: &[u8]| {
            let slot = &table.pairs[&id].ends[0];
            stun::encode(
                kind,
                [1; 12],
                &[
                    (stun::USERNAME, slot.user.as_bytes()),
                    (stun::REALM, REALM),
                    (stun::NONCE, nonce),
                    (stun::TRANSPORT, &[17, 0, 0, 0]),
                ],
                Some(&slot.key),
            )
        };
        let first = t
            .receive(
                &stun::encode(stun::ALLOCATE, [0; 12], &[], None),
                other,
                now,
            )
            .unwrap();
        let nonce = stun::Request::parse(&first.data)
            .unwrap()
            .get(stun::NONCE)
            .unwrap();
        let allocate = request(&t, b, stun::ALLOCATE, nonce);
        let ready = t.receive(&allocate, other, now).unwrap();
        assert_eq!(stun::number(&ready.data), stun::ALLOCATE | 0x100);

        // The allocation still exists, but the original challenge has expired.
        let later = now + Duration::from_secs(62);
        let stale = request(&t, a, stun::REFRESH, b"expired");
        for _ in 0..80 {
            assert!(t.receive(&stale, addr, later).is_some());
        }
        assert!(t.receive(&stale, addr, later).is_none());
        let renew = request(&t, b, stun::REFRESH, nonce);
        let challenge = t.receive(&renew, other, later).unwrap();
        let response = stun::Request::parse(&challenge.data).unwrap();
        assert!(response.authenticated(&t.pairs[&b].ends[0].key));
        assert_eq!(&response.get(stun::ERROR).unwrap()[2..4], &[4, 38]);
        let retry = request(&t, b, stun::REFRESH, response.get(stun::NONCE).unwrap());
        let accepted = t.receive(&retry, other, later).unwrap();
        assert_eq!(stun::number(&accepted.data), stun::REFRESH | 0x100);
        assert_eq!(
            t.pairs[&b].ends[0].allocation.as_ref().unwrap().until,
            later + TTL
        );
    }
    #[test]
    fn burst_limits_refill_and_one_source_cannot_spend_the_global_budget() {
        let mut t = Table::new("127.0.0.1:7443".parse().unwrap(), 1., 200);
        let now = t.start;
        let src = "127.0.0.1:3210".parse().unwrap();
        for _ in 0..80 {
            assert!(t.bindings.allow(src, now));
        }
        assert!(!t.bindings.allow(src, now));
        assert_eq!(t.bindings.total.left, 320.);
        assert!(t.bindings.allow(src, now + Duration::from_secs(1)));
        t.bindings.total.left = 0.;
        assert!(t.challenges.allow(src, now + Duration::from_secs(1)));
        let mut b = Bucket::new(100., 50., now);
        assert!(b.take(50, now));
        assert!(!b.take(1, now));
        assert!(!b.take(51, now + Duration::from_secs(10)));
        assert!(b.take(50, now + Duration::from_secs(10)));
    }
}
