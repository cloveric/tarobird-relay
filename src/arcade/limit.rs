//! Budgets that make a public relay not worth abusing.
use std::{
    hash::{BuildHasher, RandomState},
    net::IpAddr,
    sync::Mutex,
    time::Duration,
};
use tokio::time::{Instant, sleep};

/// Neighbours in one IPv6 /64 are one source, like everybody behind one IPv4 NAT.
pub fn source(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v) => IpAddr::V6((u128::from(v) & (u128::MAX << 64)).into()),
        v => v,
    }
}

pub struct Bucket {
    left: f64,
    cap: f64,
    rate: f64,
    at: Instant,
}
impl Bucket {
    /// Starts full, refills by `rate` per second.
    pub fn new(cap: f64, rate: f64, now: Instant) -> Self {
        Self {
            left: cap,
            cap,
            rate,
            at: now,
        }
    }
    /// Takes `n`, or tells how long until that is possible.
    pub fn take(&mut self, n: f64, now: Instant) -> Result<(), Duration> {
        let passed = now.saturating_duration_since(self.at).as_secs_f64();
        self.left = (self.left + passed * self.rate).min(self.cap);
        self.at = now;
        if self.left >= n {
            self.left -= n;
            return Ok(());
        }
        Err(Duration::from_secs_f64((n - self.left) / self.rate))
    }
}

/// A fixed table bounds memory and keeps no list of addresses.
/// Two sources share a budget with probability 1/4096.
pub struct PerSource {
    buckets: Mutex<Box<[Bucket]>>,
    hash: RandomState,
}
impl PerSource {
    pub fn per_minute(n: u32) -> Self {
        let now = Instant::now();
        let n = f64::from(n);
        Self {
            buckets: Mutex::new((0..4096).map(|_| Bucket::new(n, n / 60., now)).collect()),
            hash: RandomState::new(),
        }
    }
    /// Err holds whole seconds to wait.
    pub fn take(&self, source: IpAddr) -> Result<(), u64> {
        let slot = self.hash.hash_one(source) as usize % 4096;
        self.buckets.lock().unwrap()[slot]
            .take(1., Instant::now())
            .map_err(|wait| wait.as_secs() + 1)
    }
}

/// One direction of one game. Input frames always fit in `steady`. Savestates
/// spend `bulk`, which comes back by `refill` per second, and all rooms together
/// share `shared` for them, so somebody joining elsewhere never delays a running
/// game.
pub struct Meter<'a> {
    steady: Bucket,
    bulk: Bucket,
    shared: &'a Mutex<Bucket>,
}
impl<'a> Meter<'a> {
    pub fn new(steady: f64, bulk: f64, refill: f64, shared: &'a Mutex<Bucket>) -> Self {
        let now = Instant::now();
        Self {
            steady: Bucket::new(steady, steady, now),
            bulk: Bucket::new(bulk, refill, now),
            shared,
        }
    }
    pub async fn pass(&mut self, n: usize) {
        let n = n as f64;
        if self.steady.take(n, Instant::now()).is_ok() {
            return;
        }
        while let Err(wait) = self.bulk.take(n, Instant::now()) {
            sleep(wait).await;
        }
        loop {
            let wait = self.shared.lock().unwrap().take(n, Instant::now());
            match wait {
                Ok(()) => return,
                Err(wait) => sleep(wait).await,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sources_group_networks() {
        let s = |a: &str| source(a.parse().unwrap());
        assert_eq!(s("::ffff:192.0.2.1"), s("192.0.2.1"));
        assert_ne!(s("192.0.2.1"), s("192.0.2.2"));
        assert_eq!(s("2001:db8::1"), s("2001:db8::ffff"));
        assert_ne!(s("2001:db8::1"), s("2001:db8:0:1::1"));
    }
    #[tokio::test(start_paused = true)]
    async fn budgets_refill_over_time() {
        let limit = PerSource::per_minute(6);
        let ip = "192.0.2.1".parse().unwrap();
        for _ in 0..6 {
            limit.take(ip).unwrap();
        }
        let wait = limit.take(ip).unwrap_err();
        assert!((10..=11).contains(&wait), "{wait}");
        sleep(Duration::from_secs(wait)).await;
        limit.take(ip).unwrap();
        assert!(limit.take(ip).is_err());
    }
    #[tokio::test(start_paused = true)]
    async fn a_savestate_elsewhere_never_delays_input() {
        // The shared lane is exhausted by another room for a long time.
        let now = Instant::now();
        let shared = Mutex::new(Bucket::new(20_000., 1., now));
        let _ = shared.lock().unwrap().take(20_000., now);
        let mut game = Meter::new(32_768., 1e6, 32_768., &shared);
        let start = Instant::now();
        for _ in 0..600 {
            game.pass(160).await;
            sleep(Duration::from_micros(16_667)).await;
        }
        // Ten seconds of 60 Hz input took ten seconds.
        let late = start.elapsed().as_secs_f64() - 600. * 0.016667;
        assert!(late < 0.7, "{late}");
    }
    #[tokio::test(start_paused = true)]
    async fn a_tunnel_through_a_room_gets_slow() {
        let shared = Mutex::new(Bucket::new(1e9, 1e9, Instant::now()));
        let mut m = Meter::new(32_768., 1_048_576., 32_768., &shared);
        let start = Instant::now();
        for _ in 0..64 {
            m.pass(16_384).await;
        }
        assert!(start.elapsed() < Duration::from_secs(1));
        // The allowance is gone: 6 MiB more at no more than 64 KiB/s.
        for _ in 0..384 {
            m.pass(16_384).await;
        }
        let took = start.elapsed().as_secs();
        assert!((80..=100).contains(&took), "{took}");
    }
    #[tokio::test(start_paused = true)]
    async fn full_console_states_fit_one_after_another() {
        const MIB: usize = 1024 * 1024;
        let settings = super::super::Settings::default();
        let shared = Mutex::new(Bucket::new(1e9, 1e9, Instant::now()));
        let mut m = Meter::new(settings.steady, settings.bulk, settings.refill, &shared);
        // Joining and three corrections with an incompressible 32 MiB of memory.
        let start = Instant::now();
        for _ in 0..4 * 32 * MIB / 16_384 {
            m.pass(16_384).await;
        }
        assert!(start.elapsed() < Duration::from_secs(1));
        // One more right after that waits for the refill, not for a quarter hour.
        for _ in 0..32 * MIB / 16_384 {
            m.pass(16_384).await;
        }
        let took = start.elapsed().as_secs();
        assert!((28..=33).contains(&took), "{took}");
    }
}
