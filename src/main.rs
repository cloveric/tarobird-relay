mod arcade;
mod config;
mod relay;
mod screen;
mod stream;
use anyhow::{Context, Result, bail, ensure};
use config::Config;
use relay::Host;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    net::IpAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::{OwnedSemaphorePermit, Semaphore},
    task::JoinSet,
    time::timeout,
};

struct Limit {
    slots: Arc<Semaphore>,
    registered: usize,
}
struct Handshakes {
    sources: Mutex<HashMap<IpAddr, Limit>>,
    waiting: Semaphore,
}
impl Default for Handshakes {
    fn default() -> Self {
        Self {
            sources: Mutex::default(),
            waiting: Semaphore::new(128),
        }
    }
}

// Registration covers both waiting and active handshakes, including cancellation.
struct Registration(Arc<Handshakes>, IpAddr);
pub(crate) struct Slot {
    _permit: OwnedSemaphorePermit,
    _registration: Registration,
}
impl Drop for Registration {
    fn drop(&mut self) {
        let mut m = self.0.sources.lock().unwrap();
        let entry = m.get_mut(&self.1).unwrap();
        entry.registered -= 1;
        if entry.registered == 0 {
            m.remove(&self.1);
        }
    }
}
impl Handshakes {
    async fn tunnel(
        self: &Arc<Self>,
        ip: IpAddr,
        active: &Arc<Semaphore>,
    ) -> Option<(Slot, OwnedSemaphorePermit)> {
        let handshake = self.acquire(ip, 32).await?;
        let active = active.clone().try_acquire_owned().ok()?;
        Some((handshake, active))
    }

    async fn acquire(self: &Arc<Self>, ip: IpAddr, max: usize) -> Option<Slot> {
        let key = match ip.to_canonical() {
            IpAddr::V6(v) => IpAddr::V6((u128::from(v) & (u128::MAX << 64)).into()),
            v => v,
        };
        let slots = {
            let mut map = self.sources.lock().unwrap();
            let entry = map.entry(key).or_insert_with(|| Limit {
                slots: Arc::new(Semaphore::new(max)),
                registered: 0,
            });
            // A short FIFO absorbs simultaneous dials behind one NAT without
            // increasing active TLS work or consuming the entire tunnel listener.
            if entry.registered >= max + 64 {
                return None;
            }
            entry.registered += 1;
            entry.slots.clone()
        };
        let registration = Registration(self.clone(), key);
        // Only contended sources enter the bounded waiting room. A new
        // source can still use a free handshake slot when that room is full.
        let permit = match slots.clone().try_acquire_owned() {
            Ok(permit) => permit,
            Err(_) => {
                let _waiting = self.waiting.try_acquire().ok()?;
                timeout(Duration::from_secs(1), slots.acquire_owned())
                    .await
                    .ok()?
                    .ok()?
            }
        };
        Some(Slot {
            _permit: permit,
            _registration: registration,
        })
    }
}

struct State {
    hosts: Vec<Arc<Host>>,
    tunnel: u16,
    health: Option<u16>,
    screen: Option<Arc<screen::Screen>>,
    udp_configured: bool,
}
impl State {
    fn snapshot(&self) -> Value {
        let routes: Vec<_> = self.hosts.iter().map(|host| host.status()).collect();
        let sum = |field: &str| {
            routes
                .iter()
                .map(|r| r[field].as_u64().unwrap())
                .sum::<u64>()
        };
        let connected = routes.iter().filter(|r| r["connected"] == true).count();
        let mut out = json!({"service":"tarocub-relay","version":env!("CARGO_PKG_VERSION"),
            "publicPort":routes[0]["publicPort"],"connected":routes[0]["connected"],
            "connections":connected as u64+sum("standby")+sum("pending")+2*sum("active"),
            "pending":sum("pending"),"hosts":routes,"tunnelPort":self.tunnel,"healthPort":self.health});
        if self.udp_configured {
            let screen = &self.screen;
            let rows=self.hosts.iter().map(|host|{
                let (bytes,drops,pairs)=screen.as_ref().map(|s|s.usage(host.port)).unwrap_or_default();
                json!({"publicPort":host.port,"bytesForwarded":bytes,"droppedPackets":drops,"pairs":pairs})
            }).collect::<Vec<_>>();
            out["screenUdp"] = json!({"listening":screen.is_some(),"hosts":rows});
        }
        out
    }
    async fn serve_health(&self, mut tcp: TcpStream) -> Result<()> {
        let mut reader = BufReader::new(&mut tcp);
        let req = stream::line(&mut reader, 1024).await?;
        let mut remaining = 4096;
        loop {
            let header = stream::line(&mut reader, remaining).await?;
            if header == b"\r\n" || header == b"\n" {
                break;
            }
            remaining -= header.len();
        }
        let (status, body) = match std::str::from_utf8(&req)?.trim_end() {
            "GET /health HTTP/1.1" | "GET /health HTTP/1.0" => {
                ("200 OK", self.snapshot().to_string())
            }
            _ => ("404 Not Found", "{}".to_string()),
        };
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        tcp.write_all(response.as_bytes()).await?;
        Ok(())
    }
}
async fn status(cfg: &Config, live_only: bool) -> Result<()> {
    let port = cfg.health_port.context("healthPort is disabled")?;
    let mut tcp = TcpStream::connect(("127.0.0.1", port)).await?;
    tcp.write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await?;
    let mut data = String::new();
    tcp.take(32768).read_to_string(&mut data).await?;
    let (_, body) = data
        .split_once("\r\n\r\n")
        .context("invalid health response")?;
    let report: Value = serde_json::from_str(body)?;
    ensure!(report["service"] == "tarocub-relay", "unexpected service");

    let hosts = report["hosts"].as_array().context("missing hosts")?;
    let routes = cfg.routes()?;
    ensure!(
        report["tunnelPort"] == cfg.tunnel_port
            && hosts.len() == routes.len()
            && hosts
                .iter()
                .zip(routes)
                .all(|(host, (port, _))| host["publicPort"] == port),
        "health endpoint routes differ from configuration"
    );
    if live_only {
        return Ok(());
    }
    println!("{report}");
    ensure!(
        !hosts.is_empty() && hosts.iter().all(|h| h["connected"] == true),
        "not all hosts connected"
    );
    Ok(())
}

async fn accept(listener: &TcpListener) -> (TcpStream, IpAddr) {
    loop {
        match listener.accept().await {
            Ok((s, addr)) => {
                stream::tune(&s);
                return (s, addr.ip().to_canonical());
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
}
async fn serve(cfg: Config, acceptor: tokio_rustls::TlsAcceptor) -> Result<()> {
    let mut tasks = JoinSet::<()>::new();
    let screen = if let Some(settings) = &cfg.screen_udp {
        match tokio::net::UdpSocket::bind((cfg.tunnel_host, cfg.tunnel_port)).await {
            Ok(socket) => {
                let relay = screen::Screen::new(settings, cfg.tunnel_port);
                tasks.spawn(relay.clone().run(socket));
                Some(relay)
            }
            Err(_) => {
                eprintln!("Screen UDP unavailable on the tunnel port. Continuing with TCP.");
                None
            }
        }
    } else {
        None
    };
    let mut routes = HashMap::new();
    let mut listeners = Vec::new();
    let mut hosts = Vec::new();
    for (port, pin) in cfg.routes()? {
        let listener = TcpListener::bind((cfg.public_host, port))
            .await
            .with_context(|| format!("cannot bind public port {port}"))?;
        let udp = screen
            .as_ref()
            .filter(|_| cfg.screen_udp.as_ref().is_some_and(|x| x.allows(pin)))
            .cloned();
        let host = Arc::new(Host::new(port, &cfg, udp));
        routes.insert(pin, host.clone());
        hosts.push(host.clone());
        listeners.push((listener, host));
    }
    let tunnel = TcpListener::bind((cfg.tunnel_host, cfg.tunnel_port))
        .await
        .context("cannot bind tunnel port")?;
    if let Some(port) = cfg.health_port {
        let health = TcpListener::bind(("127.0.0.1", port))
            .await
            .context("cannot bind health port")?;
        let state = Arc::new(State {
            hosts,
            tunnel: cfg.tunnel_port,
            health: Some(port),
            screen,
            udp_configured: cfg.screen_udp.is_some(),
        });
        tasks.spawn(async move {
            let slots = Arc::new(Semaphore::new(8));
            loop {
                let (tcp, _) = accept(&health).await;
                let Ok(guard) = slots.clone().try_acquire_owned() else {
                    continue;
                };
                let state = state.clone();
                tokio::spawn(async move {
                    let _guard = guard;
                    let _ = timeout(Duration::from_secs(3), state.serve_health(tcp)).await;
                });
            }
        });
    }
    let total = Arc::new(Semaphore::new(cfg.max_total_connections));
    for (listener, host) in listeners {
        let total = total.clone();
        tasks.spawn(async move {
            let ips = Arc::new(Handshakes::default());
            loop {
                let (tcp, ip) = accept(&listener).await;
                let Ok(slot) = host.slots.clone().try_acquire_owned() else {
                    continue;
                };
                let Ok(global) = total.clone().try_acquire_owned() else {
                    continue;
                };
                let ips = ips.clone();
                let host = host.clone();
                tokio::spawn(async move {
                    let Some(handshake) = ips.acquire(ip, 16).await else {
                        return;
                    };
                    let _slot = (slot, global);
                    let _ = host.public(tcp, ip, handshake).await;
                });
            }
        });
    }
    tasks.spawn(async move {
        let ips = Arc::new(Handshakes::default());
        // A silent TCP connection must not consume a mutual TLS handshake.
        // When all normal slots are reading, keep a small, short-lived lane
        // for clients already sending their ClientHello.
        let hellos = Arc::new(Semaphore::new(128));
        let fast = Arc::new(Semaphore::new(16));
        let slots = Arc::new(Semaphore::new(128));
        let routes = Arc::new(routes);
        loop {
            let (tcp, ip) = accept(&tunnel).await;
            let (reader, limit) = match hellos.clone().try_acquire_owned() {
                Ok(slot) => (slot, Duration::from_secs(2)),
                Err(_) => {
                    let Ok(slot) = fast.clone().try_acquire_owned() else {
                        continue;
                    };
                    (slot, Duration::from_millis(500))
                }
            };
            let ips = ips.clone();
            let slots = slots.clone();
            let tls = acceptor.config().clone();
            let routes = routes.clone();
            tokio::spawn(async move {
                let hello =
                    tokio_rustls::LazyConfigAcceptor::new(rustls::server::Acceptor::default(), tcp);
                let Ok(Ok(start)) = timeout(limit, hello).await else {
                    return;
                };
                drop(reader);
                let Some((handshake, slot)) = ips.tunnel(ip, &slots).await else {
                    return;
                };
                let Ok(Ok(tls)) = timeout(stream::OPEN, start.into_stream(tls)).await else {
                    return;
                };
                drop(handshake);
                let Ok(pin) = relay::peer(&tls) else { return };
                if let Some(host) = routes.get(&pin) {
                    let _ = host.authenticated(tls, slot).await;
                }
            });
        }
    });
    eprintln!(
        "TaroBird relay {} ready, {} host route(s)",
        env!("CARGO_PKG_VERSION"),
        cfg.additional_hosts.len() + 1
    );
    tokio::select! {
        _=tasks.join_next()=>bail!("listener stopped unexpectedly"),
        _=tokio::signal::ctrl_c()=>Ok(()),
        _=terminate()=>Ok(()),
    }
}
#[cfg(unix)]
async fn terminate() {
    use tokio::signal::unix::{SignalKind, signal};
    if let Ok(mut signal) = signal(SignalKind::terminate()) {
        signal.recv().await;
    } else {
        std::future::pending::<()>().await;
    }
}
#[cfg(not(unix))]
async fn terminate() {
    std::future::pending::<()>().await
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1).peekable();
    if args.next_if(|a| a == "arcade").is_some() {
        return arcade::main(args).await;
    }
    let mut path = PathBuf::from("relay.json");
    let mut mode = "serve";
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--config") => path = args.next().context("expected config path")?.into(),
            Some("--check") if mode == "serve" => mode = "check",
            Some("--health") if mode == "serve" => mode = "health",
            Some("--status") if mode == "serve" => mode = "status",
            Some("--version") => {
                println!("tarobird-relay {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            Some("--help" | "-h") => {
                println!(
                    "tarobird-relay [--config relay.json] [--check | --status | --health]\n--check validates routes and TLS files without listening\n--health succeeds when the event loop responds, even with offline hosts\n--status prints local health JSON, succeeds when all hosts are connected\n\ntarobird-relay arcade --help shows the rooms for TaroBird Arcade"
                );
                return Ok(());
            }
            _ => bail!("invalid arguments, see --help"),
        }
    }
    let cfg = Config::load(&path)?;
    if mode == "status" || mode == "health" {
        return timeout(Duration::from_secs(4), status(&cfg, mode == "health")).await?;
    }
    let tls = cfg.acceptor()?;
    if mode == "check" {
        println!(
            "configuration OK, {} host route(s)",
            cfg.additional_hosts.len() + 1
        );
        return Ok(());
    }
    serve(cfg, tls).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn quotas_release_and_group_ipv6_prefixes() {
        let ips = Arc::new(Handshakes::default());
        for (first, next) in [
            ("::ffff:192.0.2.1", "192.0.2.1"),
            ("2001:db8::1", "2001:db8::2"),
        ] {
            let guard = ips.acquire(first.parse().unwrap(), 1).await.unwrap();
            assert!(
                timeout(
                    Duration::from_millis(10),
                    ips.acquire(next.parse().unwrap(), 1)
                )
                .await
                .is_err()
            );
            drop(guard);
            assert!(ips.acquire(next.parse().unwrap(), 1).await.is_some());
            assert!(ips.sources.lock().unwrap().is_empty());
        }
    }
    #[tokio::test]
    async fn queued_sources_do_not_reserve_global_tunnel_slots() {
        let ips = Arc::new(Handshakes::default());
        let active = Arc::new(Semaphore::new(128));
        let mut held = Vec::new();
        let mut queued = Vec::new();
        for addr in ["192.0.2.1", "192.0.2.10"] {
            let ip = addr.parse().unwrap();
            for _ in 0..32 {
                held.push(ips.tunnel(ip, &active).await.unwrap());
            }
            for _ in 0..64 {
                let mut wait = Box::pin(ips.tunnel(ip, &active));
                std::future::poll_fn(|cx| {
                    assert!(wait.as_mut().poll(cx).is_pending());
                    std::task::Poll::Ready(())
                })
                .await;
                queued.push(wait);
            }
        }
        assert_eq!(active.available_permits(), 64);
        assert_eq!(ips.waiting.available_permits(), 0);
        let third = "127.0.0.1".parse().unwrap();
        for _ in 0..32 {
            held.push(ips.tunnel(third, &active).await.unwrap());
        }
        assert!(ips.tunnel(third, &active).await.is_none());
        drop(queued);
        drop(held);
        assert_eq!(active.available_permits(), 128);
        assert_eq!(ips.waiting.available_permits(), 128);
        assert!(ips.sources.lock().unwrap().is_empty());
    }
    #[tokio::test]
    async fn control_lines_are_bounded_and_separate() {
        let mut r = &b"abc\nok\n"[..];
        assert_eq!(stream::line(&mut r, 4).await.unwrap(), b"abc\n");
        assert_eq!(stream::line(&mut r, 4).await.unwrap(), b"ok\n");
        assert!(stream::line(&mut &b"abcd\n"[..], 4).await.is_err());
        assert!(stream::line(&mut &b"abc"[..], 4).await.is_err());
    }
}
