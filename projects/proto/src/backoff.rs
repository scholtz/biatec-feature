//! Reconnect delays with full jitter, so that many clients do not return at
//! the same moment after an outage.

use std::time::Duration;

use rand::RngExt;

pub struct Backoff {
    attempt: u32,
    base: Duration,
    max: Duration,
}

impl Backoff {
    pub fn new(base: Duration, max: Duration) -> Self {
        Self { attempt: 0, base, max }
    }

    pub fn reset(&mut self) {
        self.attempt = 0;
    }

    pub fn next_delay(&mut self) -> Duration {
        let ceiling = self.base.saturating_mul(1 << self.attempt.min(16)).min(self.max);
        self.attempt += 1;
        // At least half of the base delay prevents a tight loop.
        (self.base / 2).max(ceiling.mul_f64(rand::rng().random::<f64>()))
    }
}
