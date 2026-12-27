use crate::{
    config::{CONTROL, Config, DATA, POOL},
    screen::{Owner, Screen},
    stream::{self, OPEN, Tunnel},
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::{
    digest::{SHA256, digest},
    rand::{SecureRandom, SystemRandom},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    net::IpAddr,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncReadExt, BufReader},
    net::TcpStream,
    sync::{Semaphore, mpsc, oneshot, watch},
    time::{Instant, timeout, timeout_at},
};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    id: Uuid,
    token: String,
}
struct Pending {
    token: [u8; 32],
    tx: oneshot::Sender<Tunnel>,
}
struct Claim {
    source: IpAddr,
    tx: oneshot::Sender<Tunnel>,
}
#[derive(Default)]
struct Queue {
    waiting: HashMap<Uuid, Pending>,
    pool: VecDeque<(Uuid, oneshot::Sender<Claim>)>,
}
enum Control {
    Frame(Value),
    Probe(oneshot::Sender<watch::Receiver<u64>>),
}
struct Session {
    udp: Option<(Arc<Screen>, Owner)>,
    source: bool,
    max_idle: usize,
    queue: Mutex<Queue>,
    frames: mpsc::Sender<Control>,
    pong: watch::Sender<u64>,
    stop: watch::Sender<bool>,
}
pub struct Host {
    udp: Option<Arc<Screen>>,
    pub port: u16,
    name: String,
    pub slots: Arc<Semaphore>,
    hello_slots: Semaphore,
    burst: Semaphore,
    capacity: usize,
    current: Mutex<Option<Arc<Session>>>,
    next_probe: Mutex<Instant>,
    auth: Semaphore,
    active: Arc<Semaphore>,
}
impl Host {
    pub fn new(port: u16, cfg: &Config, udp: Option<Arc<Screen>>) -> Self {
        let cap = cfg.max_connections;
        Self {
            port,
            udp,
            name: cfg.server_name.clone(),
            capacity: cap,
            burst: Semaphore::new(1),
            hello_slots: Semaphore::new((cap / 2).max(1)),
            slots: Arc::new(Semaphore::new(cap)),
            current: Mutex::new(None),
            next_probe: Mutex::new(Instant::now()),
            auth: Semaphore::new(cap.clamp(8, 128)),
            active: Arc::new(Semaphore::new(cap)),
        }
    }
    fn session(&self) -> Result<Arc<Session>> {
        self.current.lock().unwrap().clone().context("offline")
    }
    pub fn status(&self) -> Value {
        let session = self.session().ok();
        let (pending, standby) = session
            .as_ref()
            .map(|s| {
                let queue = s.queue.lock().unwrap();
                (queue.waiting.len(), queue.pool.len())
            })
            .unwrap_or_default();
        json!({"publicPort":self.port,"connected":session.is_some(),"pending":pending,
            "standby":standby,"active":self.capacity-self.active.available_permits()})
    }
    // At most one competing control may probe the incumbent at a time. A responsive
    // control always wins. Data streams already handed off have no session owner.
    async fn install(&self, session: Arc<Session>, tls: &mut Tunnel) -> Result<()> {
        let previous = self.session().ok();
        if let Some(old) = previous.as_ref() {
            {
                let mut next = self.next_probe.lock().unwrap();
                ensure!(Instant::now() >= *next, "probe busy");
                *next = Instant::now() + Duration::from_secs(2);
            }
            let (probe, sent) = oneshot::channel();
            let mut stop = old.stop.subscribe();
            old.frames
                .try_send(Control::Probe(probe))
                .map_err(|_| anyhow::anyhow!("control busy"))?;
            // Start the probe timer only once the ping has reached the socket.
            // Congestion alone is not sufficient reason to evict a live control.
            let mut pong = timeout(Duration::from_secs(2), sent).await??;
            let mut byte = [0];
            tokio::select! {
                biased;
                _=tls.read(&mut byte)=>bail!("early control data"),
                _=pong.changed()=>bail!("owner live"),
                _=stop.changed()=>{},
                _=tokio::time::sleep(Duration::from_secs(2))=>{}
            }
        }
        let mut current = self.current.lock().unwrap();
        if let Some(old) = current.as_ref() {
            ensure!(
                previous.is_some_and(|p| Arc::ptr_eq(old, &p)),
                "owner changed"
            );
            old.close();
        }
        *current = Some(session);
        Ok(())
    }

    pub async fn authenticated(
        &self,
        mut tls: Tunnel,
        shared: tokio::sync::OwnedSemaphorePermit,
    ) -> Result<()> {
        let permit = self.auth.try_acquire()?;
        let proto = tls.get_ref().1.alpn_protocol().context("missing ALPN")?;
        if CONTROL.contains(&proto) {
            let (frames, rx) = mpsc::channel(self.capacity.min(512) + 4);
            let session = Arc::new(Session {
                udp: self
                    .udp
                    .as_ref()
                    .filter(|_| CONTROL[..2].contains(&proto))
                    .map(|s| (s.clone(), Owner::new(self.port))),
                source: proto != CONTROL[3],
                max_idle: if proto == CONTROL[0] && self.capacity >= 16 {
                    (self.capacity / 8).min(4)
                } else {
                    0
                },
                queue: Mutex::default(),
                frames,
                pong: watch::channel(0).0,
                stop: watch::channel(false).0,
            });
            let mut stop = session.stop.subscribe();
            self.install(session.clone(), &mut tls).await?;
            drop((permit, shared));
            let result = tokio::select! {
                r=session.control(tls,rx)=>r,
                _=stop.changed()=>Ok(()),
            };
            let mut owner = self.current.lock().unwrap();
            if owner.as_ref().is_some_and(|s| Arc::ptr_eq(s, &session)) {
                *owner = None;
            }
            session.close();
            return result;
        }
        let session = self.session()?;
        if proto == DATA {
            let mut reader = BufReader::new(tls);
            let answer: Answer =
                serde_json::from_slice(&timeout(OPEN, stream::line(&mut reader, 1024)).await??)?;
            ensure!(reader.buffer().is_empty(), "premature tunnel payload");
            let secret = URL_SAFE_NO_PAD.decode(answer.token)?;
            let mut q = session.queue.lock().unwrap();
            let pending = q.waiting.get(&answer.id).context("stale request")?;
            ensure!(
                bool::from(pending.token.as_slice().ct_eq(&secret)),
                "wrong token"
            );
            let pending = q.waiting.remove(&answer.id).unwrap();
            let _ = pending.tx.send(reader.into_inner());
        } else if proto == POOL {
            let (tx, rx) = oneshot::channel();
            let id = Uuid::new_v4();
            {
                let mut q = session.queue.lock().unwrap();
                ensure!(q.pool.len() < session.max_idle, "pool full");
                q.pool.push_back((id, tx));
            }
            drop((permit, shared));
            let mut byte = [0];
            let claim = tokio::select! {
                biased;
                _=tls.read(&mut byte)=>None,
                res=rx=>res.ok(),
                _=tokio::time::sleep(Duration::from_secs(270))=>None,
            };
            session
                .queue
                .lock()
                .unwrap()
                .pool
                .retain(|(key, _)| *key != id);
            if let Some(claim) = claim {
                let frame = json!({"type":"claim","source":claim.source});
                stream::send(&mut tls, format!("{frame}\n").as_bytes()).await?;
                let _ = claim.tx.send(tls);
            }
        } else {
            bail!("bad protocol");
        }
        Ok(())
    }

    pub async fn public(
        &self,
        mut client: TcpStream,
        source: IpAddr,
        handshake: crate::Slot,
    ) -> Result<()> {
        self.session()?;
        // If every slow-hello slot is busy, still admit one already-arriving
        // ClientHello. It gets a short deadline and shares all hard limits.
        let (hello_slot, deadline) = match self.hello_slots.try_acquire() {
            Ok(slot) => (slot, OPEN),
            Err(_) => (self.burst.try_acquire()?, Duration::from_millis(500)),
        };
        let initial = timeout(deadline, stream::hello(&mut client, &self.name)).await??;
        drop((handshake, hello_slot));
        let session = self.session()?;
        let mut byte = [0];
        let request = async {
            tokio::select! {
                result=session.request(source)=>result,
                _=async{
                    if matches!(client.peek(&mut byte).await, Ok(1..)){
                        // Additional TLS records stay in the TCP buffer until paired.
                        std::future::pending::<()>().await;
                    }
                }=>bail!("client disconnected")
            }
        };
        let (host, pooled) = timeout(OPEN, request).await??;
        let owner = Arc::downgrade(&session);
        drop(session);
        let _active = self.active.try_acquire()?;
        stream::splice(client, host, initial, move || {
            if pooled && let Some(session) = owner.upgrade() {
                session.queue.lock().unwrap().pool.clear();
            }
        })
        .await
    }
}

struct Remove(Weak<Session>, Uuid);
impl Drop for Remove {
    fn drop(&mut self) {
        if let Some(session) = self.0.upgrade() {
            session.queue.lock().unwrap().waiting.remove(&self.1);
        }
    }
}

impl Session {
    fn close(&self) {
        self.stop.send_replace(true);
        if let Some((udp, owner)) = &self.udp {
            udp.disconnect(*owner);
        }
        *self.queue.lock().unwrap() = Queue::default();
    }

    async fn request(self: &Arc<Self>, source: IpAddr) -> Result<(Tunnel, bool)> {
        // Pool handoff never sends device bytes until the claim has been acknowledged
        // by the local writer. An expired standby can safely fall back to cold open.
        loop {
            let Some((_, slot)) = self.queue.lock().unwrap().pool.pop_front() else {
                break;
            };
            let (tx, rx) = oneshot::channel();
            if slot.send(Claim { source, tx }).is_ok()
                && let Ok(tls) = rx.await
            {
                return Ok((tls, true));
            }
        }
        ensure!(!*self.stop.borrow(), "stale session");
        let id = Uuid::new_v4();
        let mut token = [0; 32];
        SystemRandom::new()
            .fill(&mut token)
            .map_err(|_| anyhow::anyhow!("no entropy"))?;
        let mut frame = json!({"type":"open","id":id,"token":URL_SAFE_NO_PAD.encode(token)});
        if self.source {
            frame["source"] = json!(source);
        }
        let (tx, rx) = oneshot::channel();
        self.queue
            .lock()
            .unwrap()
            .waiting
            .insert(id, Pending { token, tx });
        let _remove = Remove(Arc::downgrade(self), id);
        self.frames
            .try_send(Control::Frame(frame))
            .map_err(|_| anyhow::anyhow!("control overloaded"))?;
        Ok((rx.await?, false))
    }
    async fn control(&self, mut tls: Tunnel, mut rx: mpsc::Receiver<Control>) -> Result<()> {
        let (read, mut write) = tokio::io::split(&mut tls);
        let incoming = async {
            let mut read = BufReader::new(read);
            // A Host can still send its own pings when it cannot read ours.
            let mut deadline = Instant::now() + Duration::from_secs(45);
            loop {
                ensure!(Instant::now() < deadline, "no heartbeat reply");
                let frame: Value = serde_json::from_slice(
                    &timeout_at(deadline, stream::line(&mut read, 8192)).await??,
                )?;
                ensure!(!*self.stop.borrow(), "stale session");
                if frame == json!({"type":"ping"}) {
                    self.frames
                        .try_send(Control::Frame(json!({"type":"pong"})))
                        .map_err(|_| anyhow::anyhow!("control overloaded"))?;
                } else if frame == json!({"type":"pong"}) {
                    deadline = Instant::now() + Duration::from_secs(45);
                    self.pong.send_modify(|n| *n = n.wrapping_add(1));
                } else if let Some((udp, owner)) = &self.udp {
                    if let Some(reply) = udp.control(*owner, frame)? {
                        self.frames
                            .try_send(Control::Frame(reply))
                            .map_err(|_| anyhow::anyhow!("control overloaded"))?;
                    }
                } else {
                    bail!("invalid control frame")
                }
            }
        };
        let outgoing = async {
            stream::send(&mut write, b"{\"type\":\"ready\"}\n").await?;
            if let Some((udp, _)) = &self.udp {
                let frame = udp.ready();
                stream::send(&mut write, format!("{frame}\n").as_bytes()).await?;
            }
            if self.max_idle > 0 {
                let frame = json!({"type":"pool-ready","maxIdle":self.max_idle});
                stream::send(&mut write, format!("{frame}\n").as_bytes()).await?;
            }
            let mut ping = tokio::time::interval(Duration::from_secs(15));
            ping.tick().await;
            loop {
                let command = tokio::select! {
                    _=ping.tick()=>Control::Frame(json!({"type":"ping"})),
                    next=rx.recv()=>next.context("closed")?,
                };
                match command {
                    Control::Probe(sent) => {
                        let pong = self.pong.subscribe();
                        stream::send(&mut write, b"{\"type\":\"ping\"}\n").await?;
                        let _ = sent.send(pong);
                    }
                    Control::Frame(frame) => {
                        stream::send(&mut write, format!("{frame}\n").as_bytes()).await?
                    }
                }
            }
        };
        tokio::select! { r=incoming=>r,r=outgoing=>r }
    }
}

pub fn peer(tls: &Tunnel) -> Result<[u8; 32]> {
    let leaf = tls
        .get_ref()
        .1
        .peer_certificates()
        .and_then(|certs| certs.first())
        .context("no client certificate")?;
    Ok(digest(&SHA256, leaf.as_ref()).as_ref().try_into()?)
}
