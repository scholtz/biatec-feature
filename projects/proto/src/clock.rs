//! The time of day. For durations use `tokio::time::Instant`, which tests can move forward.

use std::time::{SystemTime, UNIX_EPOCH};

pub trait Clock: Send + Sync {
    /// Milliseconds since 1970.
    fn unix_ms(&self) -> i64;

    /// Seconds since 1970, as `$flagd.timestamp` in targeting rules.
    fn unix(&self) -> i64 {
        self.unix_ms().div_euclid(1000)
    }
}

/// The clock of the computer.
pub struct SystemClock;

impl Clock for SystemClock {
    fn unix_ms(&self) -> i64 {
        SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
    }
}
