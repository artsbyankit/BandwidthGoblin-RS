//! A speed limit shared by every stream: a token bucket refilled at the limit's rate.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub struct SpeedLimit {
    /// Bytes per second; 0 is unlimited.
    rate: AtomicU64,
    /// When the bytes already let through will have "passed" at the limit's rate.
    next_free: Mutex<Instant>,
    /// Counts changes of the rate, so sleepers notice one.
    changes: AtomicU64,
}

impl Default for SpeedLimit {
    fn default() -> Self {
        Self { rate: AtomicU64::new(0), next_free: Mutex::new(Instant::now()), changes: AtomicU64::new(0) }
    }
}

impl SpeedLimit {
    pub fn set(&self, bytes_per_sec: Option<u64>) {
        let new = bytes_per_sec.unwrap_or(0);
        // The same limit again (any other setting was saved) must not let waiting writes through.
        if self.rate.swap(new, Ordering::Relaxed) == new {
            return;
        }
        // Waits booked at the old rate are dropped: a raised or lifted limit applies now.
        *self.next_free.lock().unwrap() = Instant::now();
        self.changes.fetch_add(1, Ordering::Relaxed);
    }

    pub fn get(&self) -> Option<u64> {
        match self.rate.load(Ordering::Relaxed) {
            0 => None,
            rate => Some(rate),
        }
    }

    /// How long the caller must wait before using `bytes` it has just received.
    fn reserve(&self, bytes: u64, now: Instant) -> Duration {
        let Some(rate) = self.get() else { return Duration::ZERO };
        let cost = Duration::from_secs_f64(bytes as f64 / rate as f64);
        let mut next_free = self.next_free.lock().unwrap();
        // Unused time isn't saved up beyond a short burst.
        let start = (*next_free).max(now.checked_sub(Duration::from_millis(100)).unwrap_or(now));
        *next_free = start + cost;
        (start + cost).saturating_duration_since(now)
    }

    pub async fn throttle(&self, bytes: u64) {
        let seen = self.changes.load(Ordering::Relaxed);
        let until = Instant::now() + self.reserve(bytes, Instant::now());
        // Slept in short steps, so a change of the limit is felt within a tenth of a second.
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() || self.changes.load(Ordering::Relaxed) != seen {
                return;
            }
            tokio::time::sleep(left.min(Duration::from_millis(100))).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unlimited_never_waits() {
        let limit = SpeedLimit::default();
        assert_eq!(limit.reserve(10_000_000, Instant::now()), Duration::ZERO);
    }

    #[test]
    fn waits_add_up_to_the_rate() {
        let limit = SpeedLimit::default();
        limit.set(Some(1_000_000));
        let now = Instant::now();
        let mut last = Duration::ZERO;
        for _ in 0..10 {
            last = limit.reserve(500_000, now);
        }
        // 5 MB at 1 MB/s is 5 s, less at most the 100 ms burst.
        assert!((4.89..=5.0).contains(&last.as_secs_f64()), "{last:?}");
    }
}
