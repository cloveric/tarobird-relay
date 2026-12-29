use super::{Arcade, Settings, acceptor, health, wire};
use anyhow::{Context, Result, bail, ensure};
use std::{
    ffi::OsString,
    fs,
    io::{ErrorKind, IsTerminal, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::net::TcpListener;
use wire::{PORT, Token};

const HELP: &str = "tarobird-relay arcade [options]

Rooms for TaroBird Arcade. Needs no configuration file and no certificate.
Runs apart from the TaroBird tunnel, on its own TCP port.

  --listen ADDR:PORT   default [::]:7450, IPv4 and IPv6
  --private            only players with your link can open rooms, anybody
                       with a room code can still join
  --key-file PATH      where --private keeps its key, default ./arcade.key,
                       created on first start
  --max-rooms N        1..4096, default 64
  --bulk-mbps N        savestate traffic of all rooms together, 1..10000, default 20
  --health-port PORT   loopback only, default 7451, 0 turns it off

  --link               print the line players paste into the game and exit
  --address HOST       public name or IP address of this server, for --link
  --status             print counters of the running relay as JSON and exit
  --health             succeed if the relay is running and exit";

#[derive(PartialEq, Clone, Copy)]
enum Mode {
    Serve,
    Link,
    Status,
    Health,
}
struct Options {
    mode: Mode,
    listen: Option<SocketAddr>,
    private: bool,
    key_file: PathBuf,
    address: Option<String>,
    health: u16,
    bulk: u32,
    settings: Settings,
}
fn parse(args: impl Iterator<Item = OsString>) -> Result<Option<Options>> {
    let mut o = Options {
        mode: Mode::Serve,
        listen: None,
        private: false,
        key_file: "arcade.key".into(),
        address: None,
        health: 7451,
        bulk: 20,
        settings: Settings::default(),
    };
    let mut args = args;
    while let Some(arg) = args.next() {
        let name = arg.to_str().context("invalid argument")?;
        let mut value = || args.next().with_context(|| format!("{name} needs a value"));
        let text = |v: OsString| v.into_string().ok().context("invalid value");
        let mode = match name {
            "--link" => Mode::Link,
            "--status" => Mode::Status,
            "--health" => Mode::Health,
            _ => Mode::Serve,
        };
        if mode != Mode::Serve {
            ensure!(
                o.mode == Mode::Serve,
                "choose one of --link, --status, --health"
            );
            o.mode = mode;
            continue;
        }
        match name {
            "--listen" => {
                let addr = text(value()?)?
                    .parse()
                    .context("--listen needs ADDR:PORT")?;
                o.listen = Some(addr);
            }
            "--private" => o.private = true,
            "--key-file" => o.key_file = value()?.into(),
            "--address" => o.address = Some(text(value()?)?),
            "--health-port" => o.health = text(value()?)?.parse().context("invalid port")?,
            "--max-rooms" => {
                let n = text(value()?)?.parse()?;
                ensure!((1..=4096).contains(&n), "--max-rooms must be 1..4096");
                o.settings.max_rooms = n;
            }
            "--bulk-mbps" => {
                o.bulk = text(value()?)?.parse()?;
                ensure!(
                    (1..=10_000).contains(&o.bulk),
                    "--bulk-mbps must be 1..10000"
                );
            }
            "--help" | "-h" => return Ok(None),
            _ => bail!("unknown option {name}, see tarobird-relay arcade --help"),
        }
    }
    Ok(Some(o))
}

fn load(path: &Path) -> Result<Option<Token>> {
    match fs::read_to_string(path) {
        Ok(s) => Token::parse(s.trim())
            .map(Some)
            .with_context(|| format!("{} is damaged", path.display())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
}
fn load_or_create(path: &Path) -> Result<Token> {
    if let Some(key) = load(path)? {
        return Ok(key);
    }
    let key = Token::random();
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options
        .open(path)
        .with_context(|| format!("cannot create {}", path.display()))?;
    writeln!(file, "{}", key.text())?;
    file.sync_all()?;
    Ok(key)
}

fn listen(addr: Option<SocketAddr>) -> Result<TcpListener> {
    let bind = |addr: SocketAddr| -> Result<TcpListener> {
        let kind = socket2::Type::STREAM;
        let socket = socket2::Socket::new(socket2::Domain::for_address(addr), kind, None)?;
        if addr.is_ipv6() {
            socket.set_only_v6(false)?;
        }
        #[cfg(unix)]
        socket.set_reuse_address(true)?;
        socket.set_nonblocking(true)?;
        socket.bind(&addr.into())?;
        socket.listen(1024)?;
        Ok(TcpListener::from_std(socket.into())?)
    };
    match addr {
        Some(addr) => bind(addr).with_context(|| format!("cannot listen on {addr}")),
        // Some servers have IPv6 switched off.
        None => bind(([0u16; 8], PORT).into())
            .or_else(|_| bind(([0u8; 4], PORT).into()))
            .with_context(|| format!("cannot listen on port {PORT}")),
    }
}

pub async fn main(args: impl Iterator<Item = OsString>) -> Result<()> {
    let Some(o) = parse(args)? else {
        println!("{HELP}");
        return Ok(());
    };
    let port = o.listen.map_or(PORT, |a| a.port());
    match o.mode {
        Mode::Status => {
            println!("{}", health::query(o.health).await?);
            return Ok(());
        }
        Mode::Health => return health::query(o.health).await.map(drop),
        Mode::Link => {
            let address = o.address.context("--link needs --address")?;
            let key = match o.private {
                true => Some(load(&o.key_file)?.context("no key yet, start the relay once")?),
                false => None,
            };
            println!("{}", wire::link(&address, port, key.as_ref())?);
            return Ok(());
        }
        Mode::Serve => {}
    }
    let link = |key| match &o.address {
        Some(address) => wire::link(address, port, key).map(Some),
        None => Ok(None),
    };
    link(None)?;
    let key = o.private.then(|| load_or_create(&o.key_file)).transpose()?;
    let listener = listen(o.listen)?;
    let port = listener.local_addr()?.port();
    let arcade = Arc::new(Arcade::new(o.settings, key, o.bulk));
    let probe = match o.health {
        0 => None,
        p => Some(
            TcpListener::bind(("127.0.0.1", p))
                .await
                .with_context(|| format!("cannot listen on health port {p}"))?,
        ),
    };
    let kind = if key.is_some() { "private" } else { "open" };
    eprintln!(
        "TaroBird Arcade relay {} ready on TCP {port}, {kind}, up to {} rooms",
        env!("CARGO_PKG_VERSION"),
        o.settings.max_rooms
    );
    // The key opens rooms, so it stays out of service logs.
    match link(key.as_ref())? {
        Some(line) if key.is_none() || std::io::stderr().is_terminal() => {
            eprintln!("Paste this line into the game:\n{line}");
        }
        _ => eprintln!("For the line players paste into the game, run it again with --link"),
    }
    let report = {
        let arcade = arcade.clone();
        async move {
            match probe {
                Some(listener) => arcade.report(listener, port).await,
                None => std::future::pending().await,
            }
        }
    };
    tokio::select! {
        () = arcade.serve(listener, acceptor()?) => bail!("listener stopped unexpectedly"),
        () = report => bail!("health listener stopped unexpectedly"),
        _ = tokio::signal::ctrl_c() => Ok(()),
        () = crate::terminate() => Ok(()),
    }
}
