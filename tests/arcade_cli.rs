//! The installed command, as an operator uses it.
#![cfg(unix)]
use std::{
    io::{BufRead, BufReader},
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Child, Command, Output, Stdio},
};

const BIN: &str = env!("CARGO_BIN_EXE_tarobird-relay");
fn arcade(args: &[&str]) -> Command {
    let mut c = Command::new(BIN);
    c.arg("arcade").args(args);
    c
}
fn text(out: &Output) -> (String, String) {
    let s = |b: &[u8]| String::from_utf8(b.to_vec()).unwrap();
    (s(&out.stdout), s(&out.stderr))
}
fn free_port() -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port().to_string()
}
struct Relay(Child);
impl Drop for Relay {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
/// Starts the service and returns its first two log lines.
fn serve(args: &[&str]) -> (Relay, String) {
    let mut child = arcade(args).stderr(Stdio::piped()).spawn().unwrap();
    let mut log = BufReader::new(child.stderr.take().unwrap());
    let relay = Relay(child);
    let mut said = String::new();
    for _ in 0..2 {
        log.read_line(&mut said).unwrap();
    }
    (relay, said)
}
struct Dir(PathBuf);
impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("tarobird-{name}-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_private_relay_keeps_its_key_and_its_logs_clean() {
    let dir = Dir::new("private");
    let file = dir.0.join("open.key");
    let key = file.to_str().unwrap();
    let link = [
        "--private",
        "--key-file",
        key,
        "--address",
        "play.example.com",
        "--link",
    ];
    let early = arcade(&link).output().unwrap();
    assert!(!early.status.success() && !file.exists());

    let health = free_port();
    let run = [
        "--listen",
        "127.0.0.1:0",
        "--health-port",
        &health,
        "--private",
        "--key-file",
        key,
        "--address",
        "play.example.com",
    ];
    let (relay, log) = serve(&run);
    assert!(log.contains("private, up to 64 rooms"), "{log}");
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    let secret = std::fs::read_to_string(&file).unwrap();
    assert_eq!(secret.trim().len(), 43);
    assert!(!log.contains(secret.trim()), "the key belongs in no log");

    let (line, _) = text(&arcade(&link).output().unwrap());
    let want = format!("tarobird-relay://play.example.com#k={}\n", secret.trim());
    assert_eq!(line, want);

    let status = arcade(&["--status", "--health-port", &health])
        .output()
        .unwrap();
    assert!(status.status.success());
    let (json, _) = text(&status);
    for part in [
        r#""private":true"#,
        r#""rooms":0"#,
        r#""service":"tarobird-relay-arcade""#,
    ] {
        assert!(json.contains(part), "{json}");
    }
    drop(relay);
    let down = arcade(&["--health", "--health-port", &health])
        .status()
        .unwrap();
    assert!(!down.success());
    // The link survives a restart.
    let _relay = serve(&run);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), secret);

    std::fs::write(&file, "damaged").unwrap();
    let (_, error) = text(&arcade(&run).output().unwrap());
    assert!(error.contains("damaged"), "{error}");
}

#[test]
fn an_open_relay_needs_nothing() {
    let (_relay, log) = serve(&["--listen", "127.0.0.1:0", "--health-port", "0"]);
    assert!(log.contains("open, up to 64 rooms"), "{log}");
    let (line, _) = text(
        &arcade(&["--link", "--address", "192.0.2.7"])
            .output()
            .unwrap(),
    );
    assert_eq!(line, "tarobird-relay://192.0.2.7\n");
}

#[test]
fn mistakes_are_named() {
    for (args, hint) in [
        (&["--port", "1"][..], "--port"),
        (&["--listen", "7450"], "ADDR:PORT"),
        (&["--max-rooms", "5000"], "1..4096"),
        (&["--link"], "--address"),
        (
            &["--link", "--address", "play.example.com:7450"],
            "without a port",
        ),
        (&["--link", "--status"], "choose one"),
        (&["--key-file"], "needs a value"),
    ] {
        let out = arcade(args).output().unwrap();
        assert!(!out.status.success());
        let (_, error) = text(&out);
        assert!(error.contains(hint), "{args:?}: {error}");
    }
    let help = arcade(&["--help"]).output().unwrap();
    assert!(help.status.success() && text(&help).0.contains("--private"));
    // The tunnel's own arguments work as before.
    let old = Command::new(BIN)
        .args(["--config", "/nowhere/relay.json", "--check"])
        .output()
        .unwrap();
    assert!(!old.status.success() && text(&old).1.contains("cannot open relay configuration"));
}
