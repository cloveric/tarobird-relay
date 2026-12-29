//! `tarobird-relay arcade`: short room codes for TaroBird Arcade.
//!
//! A separate mode with its own port and process. It shares no state,
//! configuration or certificate with the TaroBird tunnel. The relay is not
//! trusted: players derive their keys from a secret it never sees.
mod cli;
mod health;
mod limit;
mod pair;
mod rooms;
#[cfg(test)]
mod tests;
mod wire;
use crate::{Handshakes, stream};
use anyhow::{Context, Result, ensure};
pub use cli::main;
use limit::{Bucket, PerSource};
use pair::{End, farewell};
use rooms::{QUEUE, Rooms};
use std::{
    net::IpAddr,
    sync::{Arc, Mutex, atomic::AtomicU64},
    time::Duration,
};
use tokio::{
    io::{AsyncBufRead, AsyncWrite, BufReader},
    net::{TcpListener, TcpStream},
    sync::{Semaphore, mpsc},
    time::{Instant, timeout},
};
use tokio_rustls::TlsAcceptor;
use wire::{First, FromGuest, FromHost, Refusal, Reply, RoomId, Token};

type Stream = tokio_rustls::server::TlsStream<TcpStream>;

#[derive(Clone, Copy)]
pub struct Settings {
    max_rooms: usize,
    rooms_per_source: usize,
    /// Connections of one source at the same time.
    seats: usize,
    /// Close a room nobody plays in.
    waiting: Duration,
    /// Keep a room whose host connection was lost.
    away: Duration,
    /// Keep a released id out of use.
    resting: Duration,
    /// Both data connections must arrive within this time.
    meet: Duration,
    /// Close a control connection that sent nothing.
    silence: Duration,
    /// Longest wait of a guest for an answer.
    guest: Duration,
    /// Close a game in which nobody sent anything.
    play_idle: Duration,
    /// Let the host's goodbye through after a cut.
    drain: Duration,
    /// Bytes per second and direction that always pass.
    steady: f64,
    /// Extra bytes per direction for savestates. A full PS2 state is 32 MiB.
    bulk: f64,
    /// Bytes per second by which `bulk` comes back.
    refill: f64,
}
impl Default for Settings {
    fn default() -> Self {
        let s = Duration::from_secs;
        Self {
            max_rooms: 64,
            rooms_per_source: 3,
            seats: 32,
            waiting: s(30 * 60),
            away: s(60),
            resting: s(10 * 60),
            meet: s(15),
            silence: s(45),
            guest: s(10 * 60),
            play_idle: s(60),
            drain: s(1),
            steady: 32. * 1024.,
            bulk: 128. * 1024. * 1024.,
            refill: 1024. * 1024.,
        }
    }
}
impl Settings {
    fn opened(&self, room: RoomId, epoch: u32, host_token: Token) -> Reply<'static> {
        Reply::Opened {
            room,
            epoch,
            host_token,
            ttl: self.waiting.as_secs(),
        }
    }
}

pub struct Arcade {
    settings: Settings,
    /// Present on private relays. Needed to open rooms, never to join one.
    key: Option<Token>,
    rooms: Mutex<Rooms>,
    connects: PerSource,
    opens: PerSource,
    knocks: PerSource,
    seats: Arc<Handshakes>,
    total: Arc<Semaphore>,
    /// Savestates of all rooms together.
    shared: Mutex<Bucket>,
    bytes: AtomicU64,
}
impl Arcade {
    fn new(settings: Settings, key: Option<Token>, bulk_mbps: u32) -> Self {
        let bulk = f64::from(bulk_mbps) * 125_000.;
        Self {
            settings,
            key,
            rooms: Mutex::new(Rooms::new(settings)),
            connects: PerSource::per_minute(120),
            opens: PerSource::per_minute(6),
            knocks: PerSource::per_minute(20),
            seats: Arc::default(),
            total: Arc::new(Semaphore::new(settings.max_rooms * 6 + 128)),
            shared: Mutex::new(Bucket::new(bulk.max(65_536.), bulk, Instant::now())),
            bytes: AtomicU64::new(0),
        }
    }

    async fn serve(self: Arc<Self>, listener: TcpListener, tls: TlsAcceptor) {
        let arcade = self.clone();
        let sweeper = async move {
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            loop {
                tick.tick().await;
                arcade.rooms.lock().unwrap().sweep(Instant::now());
            }
        };
        let accept = async {
            loop {
                let (tcp, ip) = crate::accept(&listener).await;
                let Ok(total) = self.total.clone().try_acquire_owned() else {
                    continue;
                };
                let source = limit::source(ip);
                if self.connects.take(source).is_err() {
                    continue;
                }
                let (arcade, tls) = (self.clone(), tls.clone());
                tokio::spawn(async move {
                    // Held for the whole connection, not just the handshake.
                    let seats = arcade.settings.seats;
                    let Some(seat) = arcade.seats.acquire(ip, seats).await else {
                        return;
                    };
                    if let Ok(Ok(stream)) = timeout(stream::OPEN, tls.accept(tcp)).await {
                        let _ = arcade.connection(stream, source, (seat, total)).await;
                    }
                });
            }
        };
        tokio::join!(sweeper, accept);
    }

    async fn connection(
        self: Arc<Self>,
        stream: Stream,
        source: IpAddr,
        seat: (crate::Slot, tokio::sync::OwnedSemaphorePermit),
    ) -> Result<()> {
        let session = stream.get_ref().1;
        ensure!(
            session.alpn_protocol() == Some(wire::ALPN),
            "other protocol"
        );
        let exporter = session.export_keying_material([0; 32], wire::EXPORTER, None)?;
        let (reader, writer) = tokio::io::split(stream);
        let mut reader = BufReader::new(reader);
        let first = timeout(stream::OPEN, stream::line(&mut reader, wire::LINE)).await?;
        let refusal = match wire::read::<First>(&first?) {
            Err(_) => Refusal::new("bad_request"),
            Ok(First::Open { proof, resume }) => {
                let (outbox, inbox) = mpsc::channel(QUEUE);
                match self.enter(source, &exporter, proof, resume, outbox) {
                    Err(refusal) => refusal,
                    Ok(key) => {
                        self.host(key, reader, writer, inbox).await;
                        return Ok(());
                    }
                }
            }
            Ok(First::Knock { room }) => {
                let (outbox, inbox) = mpsc::channel(QUEUE);
                let knock = match self.knocks.take(source) {
                    Err(wait) => Err(Refusal::later("rate_limited", wait)),
                    Ok(()) => {
                        let mut rooms = self.rooms.lock().unwrap();
                        rooms.knock(room, source, outbox, Instant::now())
                    }
                };
                match knock {
                    Err(refusal) => refusal,
                    Ok((room, guest)) => {
                        self.guest(room, guest, reader, writer, inbox).await;
                        return Ok(());
                    }
                }
            }
            Ok(First::Data { token }) => {
                let claimed = self.rooms.lock().unwrap().claim(&token);
                match claimed {
                    None => Refusal::new("bad_token"),
                    Some(seat_at_table) => {
                        let end = End {
                            reader,
                            writer,
                            _seat: seat,
                        };
                        // Fails only if the invitation was called off this instant.
                        if let Err(end) = seat_at_table.send(end) {
                            let line = Refusal::new("bad_token").line();
                            farewell(end.reader, end.writer, Some(line)).await;
                        }
                        return Ok(());
                    }
                }
            }
        };
        farewell(reader, writer, Some(refusal.line())).await;
        Ok(())
    }

    fn enter(
        &self,
        source: IpAddr,
        exporter: &[u8; 32],
        proof: Option<String>,
        resume: Option<Token>,
        outbox: rooms::Outbox,
    ) -> Result<rooms::HostKey, Refusal> {
        if let Some(key) = &self.key
            && !key.accepts(proof.as_deref(), exporter)
        {
            let wait = self.opens.take(source).err();
            return Err(match wait {
                Some(wait) => Refusal::later("rate_limited", wait),
                None => Refusal::new("unauthorized"),
            });
        }
        let now = Instant::now();
        if let Some(token) = resume {
            // Coming back is free. Guessing is not.
            let back = self.rooms.lock().unwrap().resume(&token, outbox, now);
            return back.map_err(|refusal| match self.opens.take(source) {
                Ok(()) => refusal,
                Err(wait) => Refusal::later("rate_limited", wait),
            });
        }
        self.opens
            .take(source)
            .map_err(|wait| Refusal::later("rate_limited", wait))?;
        self.rooms.lock().unwrap().open(source, outbox, now)
    }

    async fn host(
        self: &Arc<Self>,
        key: rooms::HostKey,
        reader: impl AsyncBufRead + Unpin,
        writer: impl AsyncWrite + Unpin,
        inbox: mpsc::Receiver<String>,
    ) {
        let on_line = |line: &[u8]| {
            let frame = wire::read::<FromHost>(line).map_err(|_| Refusal::new("bad_request"))?;
            let now = Instant::now();
            let meeting = self.rooms.lock().unwrap().host_says(key, frame, now);
            if let Some(meeting) = meeting {
                tokio::spawn(pair::run(self.clone(), meeting));
            }
            Ok(None)
        };
        let gone = || self.rooms.lock().unwrap().away(key, Instant::now());
        self.control(reader, writer, inbox, on_line, gone).await;
    }

    async fn guest(
        &self,
        room: u64,
        guest: u32,
        reader: impl AsyncBufRead + Unpin,
        writer: impl AsyncWrite + Unpin,
        inbox: mpsc::Receiver<String>,
    ) {
        let end = Instant::now() + self.settings.guest;
        let on_line = |line: &[u8]| {
            let now = Instant::now();
            if now >= end {
                return Err(Refusal::new("timeout"));
            }
            match wire::read(line).map_err(|_| Refusal::new("bad_request"))? {
                FromGuest::Ping => Ok(Some(Reply::Pong.line())),
                FromGuest::Msg { body } => {
                    let mut rooms = self.rooms.lock().unwrap();
                    rooms.guest_says(room, guest, &body, now).map(|()| None)
                }
            }
        };
        let gone = || self.rooms.lock().unwrap().left(room, guest, Instant::now());
        self.control(reader, writer, inbox, on_line, gone).await;
    }

    /// Runs one control connection. Reading and writing are separate loops:
    /// neither is ever cancelled in the middle of a frame to serve the other.
    async fn control(
        &self,
        mut reader: impl AsyncBufRead + Unpin,
        mut writer: impl AsyncWrite + Unpin,
        mut inbox: mpsc::Receiver<String>,
        mut on_line: impl FnMut(&[u8]) -> Result<Option<String>, Refusal>,
        gone: impl FnOnce(),
    ) {
        let (own, mut replies) = mpsc::channel::<String>(4);
        let mut last = None;
        {
            let read = async {
                // A person needs few frames. A flood is not a person.
                let mut pace = Bucket::new(256., 32., Instant::now());
                loop {
                    let line = stream::line(&mut reader, wire::LINE);
                    let line = match timeout(self.settings.silence, line).await {
                        Err(_) => return Some(Refusal::new("timeout")),
                        // The peer hung up, or sent an endless line.
                        Ok(Err(_)) => return None,
                        Ok(Ok(line)) => line,
                    };
                    if pace.take(1., Instant::now()).is_err() {
                        return Some(Refusal::new("rate_limited"));
                    }
                    match on_line(&line) {
                        Ok(None) => {}
                        Ok(Some(reply)) => {
                            let _ = own.try_send(reply);
                        }
                        Err(refusal) => return Some(refusal),
                    }
                }
            };
            let write = async {
                loop {
                    let line = tokio::select! {
                        biased;
                        line = inbox.recv() => match line {
                            Some(line) => line,
                            // The room let go of this connection. All is said.
                            None => return,
                        },
                        Some(line) = replies.recv() => line,
                    };
                    if stream::send(&mut writer, line.as_bytes()).await.is_err() {
                        return;
                    }
                }
            };
            tokio::pin!(read, write);
            tokio::select! {
                refusal = &mut read => {
                    last = refusal.map(|r| r.line());
                    gone();
                    // Whatever was queued before still goes out first.
                    write.await;
                }
                () = &mut write => gone(),
            }
        }
        farewell(reader, writer, last).await;
    }
}

/// Clients do not verify this certificate, see docs/arcade-protocol.md. It
/// hides codes and tokens from bystanders and binds the private key's proof.
fn acceptor() -> Result<TlsAcceptor> {
    let cert = rcgen::generate_simple_self_signed(["tarobird-arcade.invalid".to_string()])?;
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der());
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_single_cert(vec![cert.cert.der().clone()], key.into())
        .context("cannot create a certificate")?;
    tls.alpn_protocols = vec![wire::ALPN.to_vec()];
    tls.send_tls13_tickets = 0;
    Ok(Arc::new(tls).into())
}
