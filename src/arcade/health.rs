//! Counters on the loopback interface. No room, address or player in there.
use super::Arcade;
use crate::stream;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    time::timeout,
};

const SERVICE: &str = "tarobird-relay-arcade";

impl Arcade {
    fn snapshot(&self, port: u16) -> Value {
        let rooms = self.rooms.lock().unwrap();
        let (open, playing, waiting) = rooms.counts();
        json!({
            "service": SERVICE,
            "version": env!("CARGO_PKG_VERSION"),
            "port": port,
            "private": self.key.is_some(),
            "maxRooms": self.settings.max_rooms,
            "rooms": open,
            "playing": playing,
            "knocking": waiting,
            "roomsOpened": rooms.opened,
            "bytesForwarded": self.bytes.load(Ordering::Relaxed),
        })
    }
    pub async fn report(self: Arc<Self>, listener: TcpListener, port: u16) {
        loop {
            // One request at a time is plenty for a local probe.
            let (tcp, _) = crate::accept(&listener).await;
            let _ = timeout(Duration::from_secs(1), self.answer(tcp, port)).await;
        }
    }
    async fn answer(&self, mut tcp: TcpStream, port: u16) -> Result<()> {
        let mut reader = BufReader::new(&mut tcp);
        let request = stream::line(&mut reader, 1024).await?;
        while !matches!(&stream::line(&mut reader, 1024).await?[..], b"\r\n" | b"\n") {}
        let (status, body) = if request.starts_with(b"GET /health HTTP/1.") {
            ("200 OK", self.snapshot(port).to_string())
        } else {
            ("404 Not Found", "{}".into())
        };
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        tcp.write_all(response.as_bytes()).await?;
        Ok(())
    }
}

pub async fn query(port: u16) -> Result<Value> {
    timeout(Duration::from_secs(4), async {
        let mut tcp = TcpStream::connect(("127.0.0.1", port))
            .await
            .context("the arcade relay does not answer")?;
        tcp.write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await?;
        let mut data = String::new();
        tcp.take(8192).read_to_string(&mut data).await?;
        let (_, body) = data.split_once("\r\n\r\n").context("invalid response")?;
        let report: Value = serde_json::from_str(body)?;
        ensure!(report["service"] == SERVICE, "another service answered");
        Ok(report)
    })
    .await?
}
