use anyhow::{Context, Result, ensure};
use rustls::{
    RootCertStore, ServerConfig,
    crypto::ring::default_provider,
    pki_types::{CertificateDer, PrivateKeyDer, ServerName, pem::PemObject},
    server::WebPkiClientVerifier,
};
use serde::Deserialize;
use std::{
    collections::HashSet,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio_rustls::TlsAcceptor;

pub const CONTROL: [&[u8]; 4] = [
    b"tarocub-relay-control-v4",
    b"tarocub-relay-control-v3",
    b"tarocub-relay-control-v2",
    b"tarocub-relay-control-v1",
];
pub const DATA: &[u8] = b"tarocub-relay-data-v1";
pub const POOL: &[u8] = b"tarocub-relay-pool-v1";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Config {
    pub server_name: String,
    #[serde(default = "bind")]
    pub public_host: IpAddr,
    #[serde(default = "https")]
    pub public_port: u16,
    #[serde(default = "bind")]
    pub tunnel_host: IpAddr,
    #[serde(default = "tunnel")]
    pub tunnel_port: u16,
    pub health_port: Option<u16>,
    pub client_fingerprint256: String,
    #[serde(default)]
    pub additional_hosts: Vec<Extra>,
    #[serde(default = "capacity")]
    pub max_connections: usize,
    #[serde(default = "total")]
    pub max_total_connections: usize,
    #[serde(default, deserialize_with = "present")]
    pub screen_udp: Option<ScreenConfig>,
    tls: TlsFiles,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Extra {
    public_port: u16,
    client_fingerprint256: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TlsFiles {
    ca: PathBuf,
    cert: PathBuf,
    key: PathBuf,
}
// Reject explicit null (especially for hosts) rather than broadening access.
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScreenConfig {
    pub address: std::net::Ipv4Addr,
    #[serde(default, deserialize_with = "present")]
    hosts: Option<Vec<String>>,
    #[serde(default = "default_rate")]
    pub max_host_bitrate_mbps: f64,
    #[serde(default = "default_replies")]
    pub max_replies_per_second: u16,
}
fn default_replies() -> u16 {
    2500
}
fn default_rate() -> f64 {
    10.
}
impl ScreenConfig {
    pub fn allows(&self, pin: [u8; 32]) -> bool {
        self.hosts
            .as_ref()
            .is_none_or(|list| list.iter().any(|x| fingerprint(x).ok() == Some(pin)))
    }
}

fn bind() -> IpAddr {
    [0, 0, 0, 0].into()
}
fn https() -> u16 {
    443
}
fn tunnel() -> u16 {
    7443
}
fn total() -> usize {
    512
}
fn capacity() -> usize {
    256
}

fn fingerprint(raw: &str) -> Result<[u8; 32]> {
    let mut result = [0; 32];
    ensure!(
        raw.len() == 95,
        "expected a colon-separated SHA-256 fingerprint"
    );
    let mut parts = raw.split(':');
    for byte in &mut result {
        let part = parts.next().context("missing fingerprint byte")?;
        ensure!(
            part.len() == 2 && part.bytes().all(|c| c.is_ascii_hexdigit()),
            "invalid fingerprint byte"
        );
        *byte = u8::from_str_radix(part, 16)?;
    }
    ensure!(parts.next().is_none(), "invalid fingerprint");
    Ok(result)
}
fn certs(file: PathBuf) -> Result<Vec<CertificateDer<'static>>> {
    let list = CertificateDer::pem_file_iter(file)?.collect::<Result<Vec<_>, _>>()?;
    ensure!(!list.is_empty(), "empty certificate chain");
    Ok(list)
}
impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let file = std::fs::File::open(path).context("cannot open relay configuration")?;
        ensure!(
            file.metadata()?.len() <= 128 * 1024,
            "oversized configuration"
        );
        let mut cfg: Self = serde_json::from_reader(file).context("invalid relay configuration")?;
        ensure!(
            ServerName::try_from(cfg.server_name.as_str()).is_ok()
                && cfg
                    .server_name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b".-:".contains(&c)),
            "invalid serverName"
        );
        ensure!(
            (1..=4096).contains(&cfg.max_connections),
            "maxConnections must be 1..4096"
        );
        ensure!(
            (1..=4096).contains(&cfg.max_total_connections),
            "maxTotalConnections must be 1..4096"
        );
        cfg.routes()?;
        let dir = path.parent().context("missing configuration directory")?;
        for path in [&mut cfg.tls.ca, &mut cfg.tls.cert, &mut cfg.tls.key] {
            ensure!(!path.as_os_str().is_empty(), "missing TLS file path");
            *path = dir.join(&*path);
        }
        Ok(cfg)
    }
    pub fn routes(&self) -> Result<Vec<(u16, [u8; 32])>> {
        ensure!(self.additional_hosts.len() < 32, "at most 32 hosts");
        let mut ports = HashSet::new();
        for port in Some(self.tunnel_port).into_iter().chain(self.health_port) {
            ensure!(port != 0 && ports.insert(port), "invalid or duplicate port");
        }
        let mut pins = HashSet::new();
        let routes = std::iter::once((self.public_port, &self.client_fingerprint256))
            .chain(
                self.additional_hosts
                    .iter()
                    .map(|h| (h.public_port, &h.client_fingerprint256)),
            )
            .map(|(port, s)| {
                ensure!(
                    port != 0 && ports.insert(port),
                    "invalid or duplicate public port"
                );
                let pin = fingerprint(s)?;
                ensure!(pins.insert(pin), "each host needs its own certificate");
                Ok((port, pin))
            })
            .collect::<Result<Vec<_>>>()?;
        if let Some(udp) = &self.screen_udp {
            ensure!(
                self.tunnel_host.is_ipv4()
                    && !udp.address.is_unspecified()
                    && !udp.address.is_multicast()
                    && !udp.address.is_broadcast(),
                "screenUdp requires an IPv4 tunnel listener and a unicast address"
            );
            ensure!(
                (1.0..=200.0).contains(&udp.max_host_bitrate_mbps),
                "maxHostBitrateMbps must be 1..200"
            );
            ensure!(
                (200..=5000).contains(&udp.max_replies_per_second),
                "maxRepliesPerSecond must be 200..5000"
            );
            if let Some(hosts) = &udp.hosts {
                ensure!(
                    (1..=32).contains(&hosts.len()),
                    "expected 1..32 screen hosts"
                );
                for name in hosts {
                    ensure!(pins.contains(&fingerprint(name)?), "unknown screen host");
                }
            }
        }
        Ok(routes)
    }
    pub fn acceptor(&self) -> Result<TlsAcceptor> {
        let provider = Arc::new(default_provider());
        let mut roots = RootCertStore::empty();
        for ca in certs(self.tls.ca.clone()).context("cannot read tunnel CA")? {
            roots.add(ca)?;
        }
        let verifier =
            WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider.clone())
                .build()?;
        let mut tls = ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_client_cert_verifier(verifier)
            .with_single_cert(
                certs(self.tls.cert.clone()).context("cannot read tunnel certificate")?,
                PrivateKeyDer::from_pem_file(&self.tls.key).context("cannot read tunnel key")?,
            )?;
        tls.send_tls13_tickets = 0;
        tls.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
        tls.alpn_protocols = CONTROL
            .into_iter()
            .chain([DATA, POOL])
            .map(Vec::from)
            .collect();
        Ok(Arc::new(tls).into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn base() -> serde_json::Value {
        json!({"serverName":"relay.test","clientFingerprint256":vec!["ab";32].join(":"),
            "tls":{"ca":"ca.pem","cert":"server.pem","key":"server.key"}})
    }
    #[test]
    fn fingerprint_requires_exact_hex_bytes() {
        assert_eq!(fingerprint(&vec!["Ab"; 32].join(":")).unwrap(), [171; 32]);
        for invalid in [
            vec!["ab"; 31].join(":"),
            vec!["+1"; 32].join(":"),
            vec!["gg"; 32].join(":"),
            vec!["01"; 33].join(":"),
        ] {
            assert!(fingerprint(&invalid).is_err());
        }
    }
    #[test]
    fn accepts_original_defaults() {
        let c: Config = serde_json::from_value(base()).unwrap();
        assert_eq!(c.routes().unwrap(), vec![(443, [171; 32])]);
        assert_eq!(
            (c.tunnel_port, c.health_port, c.max_connections),
            (7443, None, 256)
        );
    }
    #[test]
    fn unknown_features_are_not_silently_ignored() {
        for key in ["localTls", "publicPorts"] {
            let mut v = base();
            v[key] = json!({});
            assert!(serde_json::from_value::<Config>(v).is_err());
        }
    }
    #[test]
    fn screen_is_opt_in_and_restricted_to_configured_hosts() {
        let mut v = base();
        v["screenUdp"] = json!({"address":"192.0.2.1","hosts":[vec!["AB";32].join(":")]});
        let c: Config = serde_json::from_value(v.clone()).unwrap();
        c.routes().unwrap();
        let udp = c.screen_udp.unwrap();
        assert!(udp.allows([171; 32]));
        assert!(!udp.allows([172; 32]));
        assert_eq!(udp.max_host_bitrate_mbps, 10.);
        assert_eq!(udp.max_replies_per_second, 2500);
        for bad in [
            json!(null),
            json!({}),
            json!({"address":"0.0.0.0"}),
            json!({"address":"127.0.0.1","hosts":null}),
            json!({"address":"127.0.0.1","hosts":[]}),
            json!({"address":"127.0.0.1","hosts":[vec!["ac";32].join(":")]}),
            json!({"address":"127.0.0.1","maxHostBitrateMbps":0}),
            json!({"address":"127.0.0.1","maxHostBitrateMbps":201}),
            json!({"address":"127.0.0.1","maxRepliesPerSecond":199}),
            json!({"address":"127.0.0.1","maxRepliesPerSecond":5001}),
        ] {
            v["screenUdp"] = bad;
            if let Ok(cfg) = serde_json::from_value::<Config>(v.clone()) {
                assert!(cfg.routes().is_err());
            }
        }
    }
    #[test]
    fn rejects_port_and_certificate_aliases() {
        for (port, byte) in [
            (443, "cd"),
            (7443, "cd"),
            (8888, "cd"),
            (0, "cd"),
            (8444, "AB"),
        ] {
            let mut v = base();
            v["healthPort"] = json!(8888);
            v["additionalHosts"] =
                json!([{"publicPort":port,"clientFingerprint256":vec![byte;32].join(":")}]);
            assert!(
                serde_json::from_value::<Config>(v)
                    .unwrap()
                    .routes()
                    .is_err()
            );
        }
    }
}
