mod config;
mod relay;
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
    sync::Semaphore,
    task::JoinSet,
    time::timeout,
};

#[derive(Default)]
struct Handshakes(Mutex<HashMap<IpAddr, u32>>);
struct Slot(Arc<Handshakes>, IpAddr);
impl Drop for Slot {
    fn drop(&mut self) {
        let mut m = self.0.0.lock().unwrap();
        let n = m.get_mut(&self.1).unwrap();
        *n -= 1;
        if *n == 0 {
            m.remove(&self.1);
        }
    }
}
impl Handshakes {
    fn acquire(self: &Arc<Self>, ip: IpAddr, max: u32) -> Option<Slot> {
        let key = match ip.to_canonical() {
            IpAddr::V6(v) => IpAddr::V6((u128::from(v) & (u128::MAX << 64)).into()),
            v => v,
        };
        let mut map = self.0.lock().unwrap();
        let n = map.entry(key).or_default();
        if *n >= max {
            return None;
        }
        *n += 1;
        Some(Slot(self.clone(), key))
    }
}

struct State {
    hosts: Vec<Arc<Host>>,
    tunnel: u16,
    health: Option<u16>,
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
        json!({"service":"tarocub-relay","version":env!("CARGO_PKG_VERSION"),
            "publicPort":routes[0]["publicPort"],"connected":routes[0]["connected"],
            "connections":connected as u64+sum("standby")+sum("pending")+2*sum("active"),
            "pending":sum("pending"),"hosts":routes,"tunnelPort":self.tunnel,"healthPort":self.health})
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
    let mut routes = HashMap::new();
    let mut listeners = Vec::new();
    let mut hosts = Vec::new();
    for (port, pin) in cfg.routes()? {
        let listener = TcpListener::bind((cfg.public_host, port))
            .await
            .with_context(|| format!("cannot bind public port {port}"))?;
        let host = Arc::new(Host::new(port, &cfg));
        routes.insert(pin, host.clone());
        hosts.push(host.clone());
        listeners.push((listener, host));
    }
    let tunnel = TcpListener::bind((cfg.tunnel_host, cfg.tunnel_port))
        .await
        .context("cannot bind tunnel port")?;
    let mut tasks = JoinSet::<()>::new();
    if let Some(port) = cfg.health_port {
        let health = TcpListener::bind(("127.0.0.1", port))
            .await
            .context("cannot bind health port")?;
        let state = Arc::new(State {
            hosts,
            tunnel: cfg.tunnel_port,
            health: Some(port),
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
                let Some(handshake) = ips.acquire(ip, 16) else {
                    continue;
                };
                let host = host.clone();
                tokio::spawn(async move {
                    let _slot = (slot, global);
                    let _ = host.public(tcp, ip, handshake).await;
                });
            }
        });
    }
    tasks.spawn(async move {
        let ips = Arc::new(Handshakes::default());
        let slots = Arc::new(Semaphore::new(128));
        let routes = Arc::new(routes);
        loop {
            let (tcp, ip) = accept(&tunnel).await;
            let Ok(slot) = slots.clone().try_acquire_owned() else {
                continue;
            };
            let Some(handshake) = ips.acquire(ip, 32) else {
                continue;
            };
            let tls = acceptor.clone();
            let routes = routes.clone();
            tokio::spawn(async move {
                let Ok(Ok(tls)) = timeout(stream::OPEN, tls.accept(tcp)).await else {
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
    let mut args = std::env::args_os().skip(1);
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
                    "tarobird-relay [--config relay.json] [--check | --status | --health]\n--check validates routes and TLS files without listening\n--health succeeds when the event loop responds, even with offline hosts\n--status prints local health JSON, succeeds when all hosts are connected"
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
    #[test]
    fn quotas_release_and_group_ipv6_prefixes() {
        let ips = Arc::new(Handshakes::default());
        for (first, next) in [
            ("::ffff:192.0.2.1", "192.0.2.1"),
            ("2001:db8::1", "2001:db8::2"),
        ] {
            let guard = ips.acquire(first.parse().unwrap(), 1).unwrap();
            assert!(ips.acquire(next.parse().unwrap(), 1).is_none());
            drop(guard);
            assert!(ips.acquire(next.parse().unwrap(), 1).is_some());
            assert!(ips.0.lock().unwrap().is_empty());
        }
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
