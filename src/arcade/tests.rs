//! The whole service over real TCP and TLS, with a small reference client.
use super::*;
use rustls::{
    DigitallySignedStruct, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, ring::default_provider, verify_tls13_signature},
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use serde_json::{Value, json};
use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf, join,
    split,
};

/// `None` accepts any certificate, as clients do for the relay. The handshake
/// signature is still checked, which the channel binding depends on.
#[derive(Debug)]
struct Trust(Option<CertificateDer<'static>>, Arc<CryptoProvider>);
impl ServerCertVerifier for Trust {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        match &self.0 {
            Some(pin) if pin != cert => Err(rustls::Error::General("wrong pin".into())),
            _ => Ok(ServerCertVerified::assertion()),
        }
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.3 only".into()))
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.1.signature_verification_algorithms;
        verify_tls13_signature(message, cert, dss, algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.1.signature_verification_algorithms.supported_schemes()
    }
}
fn connector(pin: Option<CertificateDer<'static>>, alpn: &[u8]) -> tokio_rustls::TlsConnector {
    let provider = Arc::new(default_provider());
    let mut tls = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Trust(pin, provider)))
        .with_no_client_auth();
    if !alpn.is_empty() {
        tls.alpn_protocols = vec![alpn.to_vec()];
    }
    Arc::new(tls).into()
}

type Client = tokio_rustls::client::TlsStream<TcpStream>;
struct Peer {
    r: BufReader<ReadHalf<Client>>,
    w: WriteHalf<Client>,
    exporter: [u8; 32],
}
impl Peer {
    async fn dial(port: u16) -> Self {
        let tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        tcp.set_nodelay(true).unwrap();
        let name = "relay.test".try_into().unwrap();
        let tls = connector(None, wire::ALPN)
            .connect(name, tcp)
            .await
            .unwrap();
        let exporter = tls
            .get_ref()
            .1
            .export_keying_material([0; 32], wire::EXPORTER, None)
            .unwrap();
        let (r, w) = split(tls);
        let r = BufReader::new(r);
        Self { r, w, exporter }
    }
    async fn start(port: u16, first: Value) -> Self {
        let mut peer = Self::dial(port).await;
        peer.send(first).await;
        peer
    }
    async fn send(&mut self, frame: Value) {
        self.w
            .write_all(format!("{frame}\n").as_bytes())
            .await
            .unwrap();
        self.w.flush().await.unwrap();
    }
    async fn next(&mut self) -> Value {
        let mut line = String::new();
        timeout(Duration::from_secs(5), self.r.read_line(&mut line))
            .await
            .expect("a frame in time")
            .unwrap();
        serde_json::from_str(&line).unwrap_or(Value::Null)
    }
    async fn expect(&mut self, t: &str) -> Value {
        let v = self.next().await;
        assert_eq!(v["t"], t, "{v}");
        v
    }
    async fn refused(&mut self) -> String {
        let v = self.expect("error").await;
        assert_eq!(v["fatal"], true);
        assert!(self.over().await);
        v["code"].as_str().unwrap().into()
    }
    async fn over(&mut self) -> bool {
        let end = timeout(Duration::from_secs(5), self.r.read_u8()).await;
        end.expect("the end in time").is_err()
    }
    fn io(self) -> impl AsyncRead + AsyncWrite + Unpin {
        join(self.r, self.w)
    }
}

async fn relay_with(change: impl FnOnce(&mut Arcade), settings: Settings) -> (u16, Arc<Arcade>) {
    let mut arcade = Arcade::new(settings, None, 20);
    change(&mut arcade);
    let arcade = Arc::new(arcade);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(arcade.clone().serve(listener, acceptor().unwrap()));
    (port, arcade)
}
async fn relay(settings: Settings) -> (u16, Arc<Arcade>) {
    relay_with(|_| {}, settings).await
}
async fn open(port: u16) -> (Peer, Value) {
    let mut host = Peer::start(port, json!({"t":"open"})).await;
    let opened = host.expect("opened").await;
    (host, opened)
}
/// Knock, admit, connect. Returns the guest number and both data connections.
async fn play(port: u16, host: &mut Peer, room: &Value) -> (u64, Peer, Peer) {
    let mut guest = Peer::start(port, json!({"t":"knock","room":room})).await;
    guest.expect("ringing").await;
    let n = host.expect("knock").await["guest"].as_u64().unwrap();
    host.send(json!({"t":"admit","guest":n})).await;
    let (h, g) = (host.expect("data").await, guest.expect("data").await);
    assert_eq!((h["guest"].as_u64(), g.get("guest")), (Some(n), None));
    assert!(guest.over().await);
    let mut a = Peer::start(port, json!({"t":"data","token":h["token"]})).await;
    let mut b = Peer::start(port, json!({"t":"data","token":g["token"]})).await;
    a.expect("ready").await;
    b.expect("ready").await;
    (n, a, b)
}
async fn pass(from: &mut Peer, to: &mut Peer, bytes: &[u8]) {
    from.w.write_all(bytes).await.unwrap();
    from.w.flush().await.unwrap();
    let mut got = vec![0; bytes.len()];
    let read = timeout(Duration::from_secs(5), to.r.read_exact(&mut got));
    read.await.expect("bytes in time").unwrap();
    assert!(got == bytes);
}

#[tokio::test]
async fn strangers_meet_and_play_end_to_end() {
    let (port, arcade) = relay(Settings::default()).await;
    let (mut host, opened) = open(port).await;
    assert_eq!(
        (&opened["epoch"], &opened["ttl"]),
        (&json!(1), &json!(1800))
    );
    let mut guest = Peer::start(port, json!({"t":"knock","room":opened["room"]})).await;
    let ringing = guest.expect("ringing").await;
    let n = host.expect("knock").await["guest"].clone();
    assert_eq!((&ringing["guest"], &ringing["epoch"]), (&n, &json!(1)));
    guest.send(json!({"t":"msg","body":"cGFrZS0x"})).await;
    assert_eq!(
        host.next().await,
        json!({"t":"msg","guest":n,"body":"cGFrZS0x"})
    );
    host.send(json!({"t":"msg","guest":n,"body":"cGFrZS0y"}))
        .await;
    assert_eq!(guest.next().await, json!({"t":"msg","body":"cGFrZS0y"}));
    guest.send(json!({"t":"ping"})).await;
    guest.expect("pong").await;
    host.send(json!({"t":"ping"})).await;
    host.expect("pong").await;
    host.send(json!({"t":"admit","guest":n})).await;
    let (h, g) = (host.expect("data").await, guest.expect("data").await);

    // The guest arrives first and must wait for the host.
    let mut b = Peer::start(port, json!({"t":"data","token":g["token"]})).await;
    let mut a = Peer::start(port, json!({"t":"data","token":h["token"]})).await;
    a.expect("ready").await;
    b.expect("ready").await;
    // A token works once.
    let mut again = Peer::start(port, json!({"t":"data","token":g["token"]})).await;
    assert_eq!(again.refused().await, "bad_token");

    // The players' own TLS runs inside, with the host as the server.
    let cert = rcgen::generate_simple_self_signed(["arcade".to_string()]).unwrap();
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der());
    let tls = rustls::ServerConfig::builder_with_provider(Arc::new(default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.cert.der().clone()], key.into())
        .unwrap();
    let inner = TlsAcceptor::from(Arc::new(tls));
    let pinned = connector(Some(cert.cert.der().clone()), b"");
    let name = "arcade".try_into().unwrap();
    let (a, b) = tokio::join!(inner.accept(a.io()), pinned.connect(name, b.io()));
    let (mut a, mut b) = (a.unwrap(), b.unwrap());
    let state = vec![7; 3_000_000];
    let send = async {
        a.write_all(&state).await.unwrap();
        a.flush().await.unwrap();
    };
    let mut got = vec![0; state.len()];
    let (_, read) = tokio::join!(send, b.read_exact(&mut got));
    read.unwrap();
    assert!(got == state);
    b.write_all(b"input").await.unwrap();
    b.flush().await.unwrap();
    a.read_exact(&mut got[..5]).await.unwrap();
    assert_eq!(&got[..5], b"input");
    assert!(arcade.bytes.load(std::sync::atomic::Ordering::Relaxed) > 3_000_000);

    // The guest leaves. The room and its code stay.
    b.shutdown().await.unwrap();
    assert_eq!(host.next().await, json!({"t":"ended","guest":n}));
    let mut next = Peer::start(port, json!({"t":"knock","room":opened["room"]})).await;
    next.expect("ringing").await;
}

#[tokio::test]
async fn a_new_code_leaves_the_game_alone_and_a_kick_does_not() {
    let (port, _) = relay(Settings::default()).await;
    let (mut host, opened) = open(port).await;
    let (_, mut a, mut b) = play(port, &mut host, &opened["room"]).await;
    let mut late = Peer::start(port, json!({"t":"knock","room":opened["room"]})).await;
    late.expect("ringing").await;
    host.expect("knock").await;

    host.send(json!({"t":"rotate","id":1})).await;
    let rotated = host.expect("rotated").await;
    assert_eq!((&rotated["id"], &rotated["epoch"]), (&json!(1), &json!(2)));
    assert_ne!(rotated["room"], opened["room"]);
    assert_eq!(late.expect("closed").await["reason"], "rotated");
    assert!(late.over().await);
    let mut stale = Peer::start(port, json!({"t":"knock","room":opened["room"]})).await;
    assert_eq!(stale.refused().await, "no_room");
    pass(&mut a, &mut b, b"still").await;
    pass(&mut b, &mut a, b"here").await;

    // The goodbye travels on another connection and may arrive after the cut.
    host.send(json!({"t":"rotate","id":2,"drop":true})).await;
    assert_eq!(host.expect("rotated").await["epoch"], 3);
    tokio::time::sleep(Duration::from_millis(100)).await;
    a.w.write_all(b"bye").await.unwrap();
    a.w.flush().await.unwrap();
    let mut bye = [0; 3];
    b.r.read_exact(&mut bye).await.unwrap();
    assert_eq!(&bye, b"bye");
    assert!(b.over().await);
    // The host still owns the room and was not told what it did itself.
    host.send(json!({"t":"ping"})).await;
    host.expect("pong").await;
}

#[tokio::test]
async fn a_kicked_guest_cannot_stay_by_ignoring_it() {
    let (port, _) = relay(Settings::default()).await;
    let (mut host, opened) = open(port).await;
    let (n, mut a, mut b) = play(port, &mut host, &opened["room"]).await;
    host.send(json!({"t":"drop","guest":n})).await;
    // Neither side closes on its own.
    let start = Instant::now();
    let noise = async {
        while b.w.write_all(b"noise").await.is_ok() && b.w.flush().await.is_ok() {
            tokio::time::sleep(Duration::from_millis(16)).await;
        }
    };
    timeout(Duration::from_secs(8), noise).await.expect("cut");
    assert!(start.elapsed() < Duration::from_secs(5));
    while a.r.read_u8().await.is_ok() {}
}

#[tokio::test]
async fn private_relays_want_the_key_for_rooms_only() {
    let key = Token::random();
    let (port, _) = relay_with(|a| a.key = Some(key), Settings::default()).await;
    let mut none = Peer::start(port, json!({"t":"open"})).await;
    assert_eq!(none.refused().await, "unauthorized");
    let mut wrong = Peer::dial(port).await;
    let proof = Token::random().proof(&wrong.exporter);
    wrong.send(json!({"t":"open","proof":proof})).await;
    assert_eq!(wrong.refused().await, "unauthorized");
    // A proof recorded on one connection is worthless on another.
    let other = Peer::dial(port).await;
    let mut replay = Peer::dial(port).await;
    replay
        .send(json!({"t":"open","proof":key.proof(&other.exporter)}))
        .await;
    assert_eq!(replay.refused().await, "unauthorized");
    let mut host = Peer::dial(port).await;
    let proof = key.proof(&host.exporter);
    host.send(json!({"t":"open","proof":proof})).await;
    let opened = host.expect("opened").await;
    // Friends need nothing but the code.
    let (_, mut a, mut b) = play(port, &mut host, &opened["room"]).await;
    pass(&mut a, &mut b, b"hello").await;
    // Knowing the room token alone does not help either.
    let resume = json!({"t":"open","resume":opened["host_token"]});
    let mut thief = Peer::start(port, resume).await;
    assert_eq!(thief.refused().await, "unauthorized");
}

#[tokio::test]
async fn a_host_comes_back_without_ending_the_game() {
    let (port, _) = relay(Settings::default()).await;
    let (mut host, opened) = open(port).await;
    let (n, mut a, mut b) = play(port, &mut host, &opened["room"]).await;
    let resume = json!({"t":"open","resume":opened["host_token"]});
    // Once while the old connection still looks alive, once after a crash.
    let mut second = Peer::start(port, resume.clone()).await;
    assert_eq!(second.expect("opened").await, opened);
    assert_eq!(host.expect("closed").await["reason"], "replaced");
    assert!(host.over().await);
    drop(second);
    let mut third = Peer::start(port, resume).await;
    assert_eq!(third.expect("opened").await, opened);
    pass(&mut a, &mut b, b"never noticed").await;
    drop(a);
    assert!(b.over().await);
    assert_eq!(third.next().await, json!({"t":"ended","guest":n}));
    // Closing for good.
    third.send(json!({"t":"close"})).await;
    assert_eq!(third.expect("closed").await["reason"], "closed");
    let resume = json!({"t":"open","resume":opened["host_token"]});
    let mut fourth = Peer::start(port, resume).await;
    assert_eq!(fourth.refused().await, "no_room");
}

#[tokio::test]
async fn nonsense_is_turned_away() {
    let (port, arcade) = relay(Settings::default()).await;
    for bad in [
        json!({"t":"hello"}),
        json!({"t":"knock"}),
        // The secret half of a code must never get this far.
        json!({"t":"knock","room":"K7M-9P2"}),
        json!({"t":"knock","room":"K7M9P2"}),
        json!({"t":"data","token":"short"}),
        json!([]),
    ] {
        assert_eq!(Peer::start(port, bad).await.refused().await, "bad_request");
    }
    let token = json!({"t":"data","token":Token::random()});
    assert_eq!(Peer::start(port, token).await.refused().await, "bad_token");
    let mut long = Peer::dial(port).await;
    let _ = long.w.write_all(&vec![b'x'; 20_000]).await;
    let _ = long.w.flush().await;
    assert!(long.over().await);
    // Other protocols end during the handshake.
    let tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let name = "relay.test".try_into().unwrap();
    assert!(connector(None, b"h2").connect(name, tcp).await.is_err());
    let tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let name = "relay.test".try_into().unwrap();
    let mut mute = connector(None, b"").connect(name, tcp).await.unwrap();
    assert!(mute.read_u8().await.is_err());
    let (mut host, _) = open(port).await;
    host.send(json!({"t":"knock","room":"K7M"})).await;
    assert_eq!(host.refused().await, "bad_request");
    assert_eq!(arcade.rooms.lock().unwrap().counts(), (1, 0, 0));
}

#[tokio::test]
async fn budgets_apply_per_address() {
    let (port, _) = relay(Settings::default()).await;
    for _ in 0..6 {
        let (mut host, _) = open(port).await;
        host.send(json!({"t":"close"})).await;
        host.expect("closed").await;
    }
    let mut host = Peer::start(port, json!({"t":"open"})).await;
    let v = host.expect("error").await;
    assert_eq!(
        (&v["code"], &v["fatal"]),
        (&json!("rate_limited"), &json!(true))
    );
    assert!((1..=11).contains(&v["retry"].as_u64().unwrap()));
    for n in 0..21 {
        let mut guest = Peer::start(port, json!({"t":"knock","room":"K7M"})).await;
        let want = if n < 20 { "no_room" } else { "rate_limited" };
        assert_eq!(guest.refused().await, want, "{n}");
    }
}

#[tokio::test]
async fn silence_ends_everything_eventually() {
    let settings = Settings {
        meet: Duration::from_millis(500),
        silence: Duration::from_millis(900),
        play_idle: Duration::from_millis(700),
        away: Duration::from_millis(400),
        ..Settings::default()
    };
    let (port, arcade) = relay(settings).await;
    // Nobody else shows up.
    let (mut host, opened) = open(port).await;
    let mut guest = Peer::start(port, json!({"t":"knock","room":opened["room"]})).await;
    guest.expect("ringing").await;
    let n = host.expect("knock").await["guest"].clone();
    host.send(json!({"t":"admit","guest":n})).await;
    let token = host.expect("data").await["token"].clone();
    let mut a = Peer::start(port, json!({"t":"data","token":token})).await;
    assert_eq!(a.refused().await, "peer_missing");
    assert_eq!(host.next().await, json!({"t":"ended","guest":n}));
    let token = guest.expect("data").await["token"].clone();
    let mut b = Peer::start(port, json!({"t":"data","token":token})).await;
    assert_eq!(b.refused().await, "bad_token");
    // A game without a single byte.
    let (n, mut a, mut b) = play(port, &mut host, &opened["room"]).await;
    assert!(a.over().await && b.over().await);
    assert_eq!(host.next().await, json!({"t":"ended","guest":n}));
    // A host that sends nothing, not even pings.
    assert_eq!(host.refused().await, "timeout");
    // Nothing is left behind, neither rooms nor connection slots.
    let all = arcade.settings.max_rooms * 6 + 128;
    let clean = async {
        while arcade.total.available_permits() != all
            || arcade.rooms.lock().unwrap().counts() != (0, 0, 0)
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(Duration::from_secs(6), clean)
        .await
        .expect("cleanup");
}

/// Sixty small frames per second, there and back. Returns sorted delays.
async fn frames(mut a: Peer, mut b: Peer, count: u32) -> (Vec<Duration>, Peer, Peer) {
    let mut tick = tokio::time::interval(Duration::from_micros(16_667));
    let mut delays = Vec::new();
    for _ in 0..count {
        tick.tick().await;
        let start = Instant::now();
        pass(&mut a, &mut b, &[1; 136]).await;
        pass(&mut b, &mut a, &[2; 136]).await;
        delays.push(start.elapsed());
    }
    delays.sort();
    (delays, a, b)
}

#[tokio::test]
async fn a_savestate_in_one_room_does_not_slow_another() {
    let slow = |a: &mut Arcade| a.shared = Mutex::new(Bucket::new(65_536., 1e6, Instant::now()));
    let (port, _) = relay_with(slow, Settings::default()).await;
    let (mut h1, o1) = open(port).await;
    let (mut h2, o2) = open(port).await;
    let (_, a, b) = play(port, &mut h1, &o1["room"]).await;
    let (_, mut c, mut d) = play(port, &mut h2, &o2["room"]).await;
    let start = Instant::now();
    let copy = async {
        let state = vec![9; 3_000_000];
        let mut got = vec![0; state.len()];
        let send = async {
            c.w.write_all(&state).await.unwrap();
            c.w.flush().await.unwrap();
        };
        let (_, read) = tokio::join!(send, d.r.read_exact(&mut got));
        read.unwrap();
        start.elapsed()
    };
    let (took, (delays, _a, _b)) = tokio::join!(copy, frames(a, b, 120));
    // The shared lane holds one megabyte per second.
    assert!(took > Duration::from_secs(2), "{took:?}");
    let p95 = delays[delays.len() * 95 / 100];
    assert!(p95 < Duration::from_millis(30), "{p95:?}");
}

/// ARCADE_ROOMS=64 cargo test --release arcade::tests::load -- --ignored --nocapture
#[tokio::test(flavor = "multi_thread")]
#[ignore = "takes half a minute, prints measurements"]
async fn load() {
    let count: usize = std::env::var("ARCADE_ROOMS").map_or(64, |n| n.parse().unwrap());
    let settings = Settings {
        max_rooms: count,
        rooms_per_source: count,
        seats: 100_000,
        ..Settings::default()
    };
    // The relay runs alone on one thread, as in production.
    let (tell, told) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let lift = |a: &mut Arcade| {
                a.connects = PerSource::per_minute(1_000_000);
                a.opens = PerSource::per_minute(1_000_000);
                a.knocks = PerSource::per_minute(1_000_000);
            };
            let _ = tell.send(relay_with(lift, settings).await);
            std::future::pending::<()>().await;
        });
    });
    let (port, arcade) = told.await.unwrap();
    let mut hosts = Vec::new();
    let mut games = Vec::new();
    for _ in 0..count {
        let (mut host, opened) = open(port).await;
        let (_, a, b) = play(port, &mut host, &opened["room"]).await;
        hosts.push(host);
        games.push(tokio::spawn(frames(a, b, 60 * 20)));
    }
    let start = Instant::now();
    let mut delays = Vec::new();
    for game in games {
        delays.extend(game.await.unwrap().0);
    }
    delays.sort();
    let at = |p: usize| delays[(delays.len() - 1) * p / 1000];
    let bytes = arcade.bytes.load(std::sync::atomic::Ordering::Relaxed);
    println!(
        "{count} rooms, {bytes} bytes, {:?}, there and back:",
        start.elapsed()
    );
    println!("p50 {:?}, p99 {:?}, max {:?}", at(500), at(990), at(1000));
}
