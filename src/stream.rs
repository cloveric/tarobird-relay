use anyhow::{Result, bail, ensure};
use socket2::{SockRef, TcpKeepalive};
use std::{io::Cursor, net::IpAddr, sync::Mutex, time::Duration};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
    time::{Instant, sleep_until, timeout},
};
pub type Tunnel = tokio_rustls::server::TlsStream<TcpStream>;
pub const OPEN: Duration = Duration::from_secs(10);
const IDLE: Duration = Duration::from_secs(600);
const HELLO_LIMIT: usize = 40_000;

pub fn tune(tcp: &TcpStream) {
    let _ = tcp.set_nodelay(true);
    let sock = SockRef::from(tcp);
    let keepalive = TcpKeepalive::new().with_time(Duration::from_secs(15));
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let keepalive = keepalive
        .with_interval(Duration::from_secs(2))
        .with_retries(5);
    // Linux TCP_USER_TIMEOUT also expires when a live reader pauses and
    // advertises a zero window. Bound stalled transfers in splice instead.
    let _ = sock.set_tcp_keepalive(&keepalive);
}

pub async fn line(reader: &mut (impl AsyncBufRead + Unpin), limit: usize) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    let mut limited = reader.take((limit + 1) as u64);
    limited.read_until(b'\n', &mut data).await?;
    ensure!(
        data.len() <= limit && data.last() == Some(&b'\n'),
        "invalid frame length"
    );
    Ok(data)
}

// Only parse ClientHello. Never issue a ServerHello or decrypt the device's connection.
pub async fn hello(socket: &mut TcpStream, name: &str) -> Result<Vec<u8>> {
    let mut acceptor = rustls::server::Acceptor::default();
    let mut original = Vec::new();
    let mut buf = [0; 4096];
    loop {
        let n = socket.read(&mut buf).await?;
        ensure!(
            n != 0 && original.len() + n <= HELLO_LIMIT,
            "invalid ClientHello length"
        );
        original.extend_from_slice(&buf[..n]);
        let mut fragment = Cursor::new(&buf[..n]);
        while fragment.position() < n as u64 {
            ensure!(
                acceptor.read_tls(&mut fragment)? > 0,
                "incomplete TLS record"
            );
            let accepted = acceptor
                .accept()
                .map_err(|_| anyhow::anyhow!("bad TLS hello"))?;
            if let Some(conn) = accepted {
                let matched = match conn.client_hello().server_name() {
                    Some(s) => name.eq_ignore_ascii_case(s),
                    None => name.parse::<IpAddr>().is_ok(),
                };
                ensure!(matched, "unexpected server name");
                return Ok(original);
            }
        }
    }
}

// tokio-rustls may accept the last record before the socket is writable.
pub async fn send(writer: &mut (impl AsyncWrite + Unpin), bytes: &[u8]) -> Result<()> {
    timeout(OPEN, async {
        writer.write_all(bytes).await?;
        writer.flush().await
    })
    .await??;
    Ok(())
}
async fn pump(
    mut read: impl AsyncRead + Unpin,
    mut write: impl AsyncWrite + Unpin,
    last: &Mutex<Instant>,
    mut first: Option<impl FnOnce()>,
) -> Result<()> {
    let mut buf = [0; 8192];
    loop {
        let n = if let Some(on_stall) = first.take() {
            match timeout(OPEN, read.read(&mut buf)).await {
                Ok(result) => result?,
                Err(_) => {
                    on_stall();
                    bail!("no response from upstream");
                }
            }
        } else {
            read.read(&mut buf).await?
        };
        if n == 0 {
            write.shutdown().await?;
            return Ok(());
        }
        write.write_all(&buf[..n]).await?;
        write.flush().await?;
        *last.lock().unwrap() = Instant::now();
    }
}
pub async fn splice(
    mut client: TcpStream,
    mut host: Tunnel,
    initial: Vec<u8>,
    on_stall: impl FnOnce() + Send,
) -> Result<()> {
    send(&mut host, &initial).await?;
    drop(initial);
    // A one-way file download keeps both directions alive. Bound half-open pairs, too.
    let last = Mutex::new(Instant::now());
    let (cr, cw) = client.split();
    let (hr, hw) = tokio::io::split(host);
    let up = pump(cr, hw, &last, None::<fn()>);
    let down = pump(hr, cw, &last, Some(on_stall));
    tokio::pin!(up, down);
    async fn watchdog(last: &Mutex<Instant>, limit: Duration) {
        loop {
            let end = *last.lock().unwrap() + limit;
            sleep_until(end).await;
            if Instant::now() >= *last.lock().unwrap() + limit {
                return;
            }
        }
    }
    // A clean EOF starts a shorter inactivity window; progress extends it.
    let mut remaining = tokio::select! {
        r=&mut up=>{r?; &mut down as &mut (dyn Future<Output=Result<()>>+Unpin+Send)},
        r=&mut down=>{r?; &mut up as &mut (dyn Future<Output=Result<()>>+Unpin+Send)},
        _=watchdog(&last,IDLE)=>bail!("idle"),
    };
    *last.lock().unwrap() = Instant::now();
    tokio::select! {
        r=&mut remaining=>r,
        _=watchdog(&last, OPEN)=>bail!("idle half-close"),
    }
}
