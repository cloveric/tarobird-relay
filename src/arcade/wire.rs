//! Frames of `tarobird-arcade-room/1`. docs/arcade-protocol.md is normative.
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use ring::{
    hmac,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};
use subtle::ConstantTimeEq;

pub const ALPN: &[u8] = b"tarobird-arcade-room/1";
pub const EXPORTER: &[u8] = b"EXPORTER-tarobird-arcade-room/1";
pub const PORT: u16 = 7450;
/// One JSON object and its newline.
pub const LINE: usize = 8192;
/// 4096 bytes in unpadded base64url.
const BODY: usize = 5462;
const PROOF: &[u8] = b"tarobird-arcade-room/1\0open\0";
/// No 0/O or 1/I/L.
const ALPHABET: &[u8; 31] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";

fn random<const N: usize>() -> [u8; N] {
    let mut out = [0; N];
    SystemRandom::new()
        .fill(&mut out)
        .expect("operating system randomness");
    out
}

/// The public half of a room code. The secret half never reaches the relay.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RoomId([u8; 3]);
impl RoomId {
    pub fn random() -> Self {
        const ALL: u16 = 31 * 31 * 31;
        loop {
            let n = u16::from_le_bytes(random());
            // Reject the uneven tail, so every id is equally likely.
            if n < ALL * 2 {
                let n = usize::from(n % ALL);
                return Self([ALPHABET[n / 961], ALPHABET[n / 31 % 31], ALPHABET[n % 31]]);
            }
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        let id: [u8; 3] = s.as_bytes().try_into().ok()?;
        id.iter().all(|c| ALPHABET.contains(c)).then_some(Self(id))
    }
}
impl Serialize for RoomId {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(std::str::from_utf8(&self.0).expect("ASCII"))
    }
}
impl<'de> Deserialize<'de> for RoomId {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        // Deliberately strict: a client that sends the secret half by mistake fails at once.
        Self::parse(&String::deserialize(d)?).ok_or_else(|| D::Error::custom("bad room"))
    }
}

/// 32 random bytes, 43 characters on the wire. No Debug: tokens stay out of logs.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Token([u8; 32]);
impl Token {
    pub fn random() -> Self {
        Self(random())
    }
    pub fn parse(s: &str) -> Option<Self> {
        Some(Self(B64.decode(s).ok()?.try_into().ok()?))
    }
    pub fn text(&self) -> String {
        B64.encode(self.0)
    }
    pub fn matches(&self, other: &Self) -> bool {
        self.0.ct_eq(&other.0).into()
    }
    /// Proves that the caller holds this key, on this very TLS connection only.
    pub fn proof(&self, exporter: &[u8; 32]) -> String {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.0);
        let mut ctx = hmac::Context::with_key(&key);
        ctx.update(PROOF);
        ctx.update(exporter);
        B64.encode(ctx.sign())
    }
    pub fn accepts(&self, proof: Option<&str>, exporter: &[u8; 32]) -> bool {
        proof.is_some_and(|p| p.as_bytes().ct_eq(self.proof(exporter).as_bytes()).into())
    }
}
impl Serialize for Token {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.text())
    }
}
impl<'de> Deserialize<'de> for Token {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::parse(&String::deserialize(d)?).ok_or_else(|| D::Error::custom("bad token"))
    }
}

/// Opaque to the relay: only its size and alphabet are checked.
pub struct Body(pub String);
impl<'de> Deserialize<'de> for Body {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        let ok = s.len() <= BODY
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        ok.then_some(Self(s))
            .ok_or_else(|| D::Error::custom("bad body"))
    }
}

/// The first line decides what a connection is for.
#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum First {
    Open {
        proof: Option<String>,
        resume: Option<Token>,
    },
    Knock {
        room: RoomId,
    },
    Data {
        token: Token,
    },
}
#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum FromHost {
    Ping,
    Msg {
        guest: u32,
        body: Body,
    },
    Admit {
        guest: u32,
    },
    Drop {
        guest: u32,
    },
    Rotate {
        id: u32,
        #[serde(default)]
        drop: bool,
    },
    Close,
}
#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum FromGuest {
    Ping,
    Msg { body: Body },
}

#[derive(Serialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Reply<'a> {
    Opened {
        room: RoomId,
        epoch: u32,
        host_token: Token,
        ttl: u64,
    },
    Rotated {
        id: u32,
        room: RoomId,
        epoch: u32,
    },
    /// To the host: somebody typed this room's id.
    Knock {
        guest: u32,
    },
    /// To the guest: the host has been told.
    Ringing {
        guest: u32,
        epoch: u32,
    },
    Msg {
        #[serde(skip_serializing_if = "Option::is_none")]
        guest: Option<u32>,
        body: &'a str,
    },
    Data {
        #[serde(skip_serializing_if = "Option::is_none")]
        guest: Option<u32>,
        token: Token,
        expires: u64,
    },
    Ready,
    Left {
        guest: u32,
    },
    Ended {
        guest: u32,
    },
    Closed {
        reason: &'static str,
    },
    Pong,
    Error {
        code: &'static str,
        fatal: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        retry: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        guest: Option<u32>,
    },
}
impl Reply<'_> {
    pub fn line(&self) -> String {
        let mut s = serde_json::to_string(self).expect("serializable frame");
        s.push('\n');
        s
    }
}

/// Why a connection ends. Always the last frame before the relay closes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub code: &'static str,
    pub retry: Option<u64>,
}
impl Refusal {
    pub const fn new(code: &'static str) -> Self {
        Self { code, retry: None }
    }
    pub const fn later(code: &'static str, retry: u64) -> Self {
        Self {
            code,
            retry: Some(retry),
        }
    }
    pub fn line(&self) -> String {
        Reply::Error {
            code: self.code,
            fatal: true,
            retry: self.retry,
            id: None,
            guest: None,
        }
        .line()
    }
}

/// The single line a player pastes into the game.
pub fn link(address: &str, port: u16, key: Option<&Token>) -> Result<String> {
    let bare = address.trim_start_matches('[').trim_end_matches(']');
    let host = match bare.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V6(ip)) => format!("[{ip}]"),
        Ok(ip) => ip.to_string(),
        Err(_) => {
            ensure!(
                !address.is_empty()
                    && address.len() <= 253
                    && address
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.'),
                "--address must be a host name or an IP address, without a port"
            );
            address.to_ascii_lowercase()
        }
    };
    let port = (port != PORT).then(|| format!(":{port}"));
    let key = key.map(|k| format!("#k={}", k.text()));
    Ok(format!(
        "tarobird-relay://{host}{}{}",
        port.unwrap_or_default(),
        key.unwrap_or_default()
    ))
}

pub fn read<'a, T: Deserialize<'a>>(line: &'a [u8]) -> Result<T> {
    serde_json::from_slice(line).context("invalid frame")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ids_use_only_readable_characters() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..4000 {
            let id = RoomId::random();
            assert!(id.0.iter().all(|c| !b"01OIL".contains(c)));
            seen.insert(id);
        }
        // 4000 draws from 29,791 ids: about 3,740 distinct ones.
        assert!(seen.len() > 3500, "{}", seen.len());
        for bad in ["", "K7", "K7MX", "k7m", "K0M", "K7M-9P2", "K7é"] {
            assert!(RoomId::parse(bad).is_none(), "{bad}");
        }
    }
    #[test]
    fn proof_matches_the_documented_vector() {
        // Computed independently with Python's hmac module.
        let key = Token([0x11; 32]);
        assert_eq!(key.text(), "ERERERERERERERERERERERERERERERERERERERERERE");
        let proof = key.proof(&[0x22; 32]);
        assert_eq!(proof, "ffT7fRa0Lk6CIyIb6punh8iz9M7uMMmaYeHQvtqn_1Q");
        assert!(key.accepts(Some(&proof), &[0x22; 32]));
        assert!(!key.accepts(Some(&proof), &[0x23; 32]));
        assert!(!key.accepts(Some(""), &[0x22; 32]));
        assert!(!key.accepts(None, &[0x22; 32]));
    }
    #[test]
    fn links_are_paste_ready() {
        let key = Token([0x11; 32]);
        for (host, port, k, want) in [
            (
                "Play.Example.com",
                PORT,
                None,
                "tarobird-relay://play.example.com",
            ),
            ("192.0.2.7", 9000, None, "tarobird-relay://192.0.2.7:9000"),
            ("2001:db8::1", PORT, None, "tarobird-relay://[2001:db8::1]"),
            (
                "[2001:db8::1]",
                9000,
                None,
                "tarobird-relay://[2001:db8::1]:9000",
            ),
            (
                "play.example.com",
                PORT,
                Some(&key),
                "tarobird-relay://play.example.com#k=ERERERERERERERERERERERERERERERERERERERERERE",
            ),
        ] {
            assert_eq!(link(host, port, k).unwrap(), want);
        }
        for bad in ["", "a b", "play.example.com:9000", "https://x", "a#k=1"] {
            assert!(link(bad, PORT, None).is_err(), "{bad}");
        }
    }
    #[test]
    fn frames_reject_oversized_or_foreign_content() {
        assert!(read::<First>(br#"{"t":"knock","room":"K7M"}"#).is_ok());
        assert!(read::<First>(br#"{"t":"knock","room":"K7M","later":1}"#).is_ok());
        assert!(read::<First>(br#"{"t":"knock","room":"K7M-9P2"}"#).is_err());
        assert!(read::<First>(br#"{"t":"admit","guest":1}"#).is_err());
        let msg = |n: usize| format!(r#"{{"t":"msg","body":"{}"}}"#, "A".repeat(n));
        assert!(read::<FromGuest>(msg(BODY).as_bytes()).is_ok());
        assert!(read::<FromGuest>(msg(BODY + 1).as_bytes()).is_err());
        assert!(read::<FromGuest>(br#"{"t":"msg","body":"a+b"}"#).is_err());
        // The longest legal frame still fits in one line, both ways.
        let body = "A".repeat(BODY);
        let line = Reply::Msg {
            guest: Some(u32::MAX),
            body: &body,
        }
        .line();
        assert!(line.len() <= LINE);
    }
}
