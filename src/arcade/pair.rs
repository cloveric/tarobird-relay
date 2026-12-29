//! Joins the two data connections of a game and forwards bytes nobody here can read.
use super::{
    Arcade, Stream,
    limit::Meter,
    rooms::Meeting,
    wire::{Refusal, Reply},
};
use std::{
    io,
    sync::{Arc, Mutex, atomic::Ordering},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, ReadHalf, WriteHalf},
    sync::{OwnedSemaphorePermit, oneshot},
    time::{Instant, sleep_until, timeout},
};

const CHUNK: usize = 16 * 1024;

/// A connection that presented a valid data token.
pub struct End {
    pub reader: BufReader<ReadHalf<Stream>>,
    pub writer: WriteHalf<Stream>,
    pub _seat: (crate::Slot, OwnedSemaphorePermit),
}
impl std::fmt::Debug for End {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("End")
    }
}

/// Writes a last line and leaves time to read it.
pub async fn farewell(
    mut reader: impl AsyncRead + Unpin,
    mut writer: impl AsyncWrite + Unpin,
    line: Option<String>,
) {
    let _ = timeout(Duration::from_secs(2), async {
        if let Some(line) = line {
            writer.write_all(line.as_bytes()).await?;
        }
        writer.shutdown().await?;
        // Closing with unread input would reset the connection and could
        // destroy what was just sent.
        tokio::io::copy(&mut reader, &mut tokio::io::sink()).await
    })
    .await;
}

/// Ends when either side does, when the host cuts it, or when both fall silent.
async fn forward(arcade: &Arcade, host: &mut End, player: &mut End, cut: oneshot::Receiver<()>) {
    let ready = Reply::Ready.line();
    let greeted = timeout(Duration::from_secs(5), async {
        for writer in [&mut host.writer, &mut player.writer] {
            writer.write_all(ready.as_bytes()).await?;
            writer.flush().await?;
        }
        io::Result::Ok(())
    });
    if !matches!(greeted.await, Ok(Ok(()))) {
        return;
    }
    let settings = arcade.settings;
    let meter = || {
        Meter::new(
            settings.steady,
            settings.bulk,
            settings.refill,
            &arcade.shared,
        )
    };
    let last = Mutex::new(Instant::now());
    let to_player = pump(&mut host.reader, &mut player.writer, meter(), &last, arcade);
    let to_host = pump(&mut player.reader, &mut host.writer, meter(), &last, arcade);
    tokio::pin!(to_player, to_host);
    let silence = async {
        loop {
            let end = *last.lock().unwrap() + settings.play_idle;
            if Instant::now() >= end {
                return;
            }
            sleep_until(end).await;
        }
    };
    tokio::select! {
        _ = &mut to_player => {}
        _ = &mut to_host => {}
        _ = silence => {}
        _ = cut => {
            // The host's goodbye may still be on its way on this connection.
            let _ = timeout(settings.drain, to_player).await;
        }
    }
}

async fn pump(
    reader: &mut (impl AsyncRead + Unpin),
    writer: &mut (impl AsyncWrite + Unpin),
    mut meter: Meter<'_>,
    last: &Mutex<Instant>,
    arcade: &Arcade,
) -> io::Result<()> {
    let mut buf = vec![0; CHUNK];
    loop {
        let n = reader.read(&mut buf).await?;
        if n == 0 {
            return Ok(());
        }
        meter.pass(n).await;
        writer.write_all(&buf[..n]).await?;
        writer.flush().await?;
        *last.lock().unwrap() = Instant::now();
        arcade.bytes.fetch_add(n as u64, Ordering::Relaxed);
    }
}

pub async fn run(arcade: Arc<Arcade>, meeting: Meeting) {
    let Meeting {
        room,
        guest,
        ends: [mut host_end, mut player_end],
        mut cut,
    } = meeting;
    let (mut host, mut player) = (None, None);
    let deadline = Instant::now() + arcade.settings.meet;
    let mut line = Reply::Closed { reason: "dropped" }.line();
    while host.is_none() || player.is_none() {
        tokio::select! {
            // First: a revoked token also ends its receiver, which must not be polled again.
            biased;
            _ = &mut cut => break,
            Ok(end) = &mut host_end, if host.is_none() => host = Some(end),
            Ok(end) = &mut player_end, if player.is_none() => player = Some(end),
            _ = sleep_until(deadline) => {
                line = Refusal::new("peer_missing").line();
                break;
            }
        }
    }
    let mut parting = Some(line);
    if let (Some(host), Some(player)) = (&mut host, &mut player)
        && arcade.rooms.lock().unwrap().paired(room, guest)
    {
        forward(&arcade, host, player, cut).await;
        parting = None;
    }
    let now = Instant::now();
    arcade.rooms.lock().unwrap().ended(room, guest, now);
    let close = async |end: Option<End>| {
        if let Some(end) = end {
            farewell(end.reader, end.writer, parting.clone()).await;
        }
    };
    tokio::join!(close(host), close(player));
}
