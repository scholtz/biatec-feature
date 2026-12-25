//! Limits the requests of each SDK key.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::store::lock;

struct Bucket {
    tokens: f64,
    filled: Instant,
}

/// One token bucket per key. Only valid keys get one, so their number is
/// bounded.
pub struct RateLimit {
    per_second: f64,
    burst: f64,
    buckets: Mutex<HashMap<String, Bucket>>,
    pub refused: AtomicU64,
}

impl RateLimit {
    pub fn new(per_second: u32) -> Self {
        Self::with_burst(per_second, per_second.saturating_mul(2))
    }

    pub fn with_burst(per_second: u32, burst: u32) -> Self {
        let (per_second, burst) = (f64::from(per_second), f64::from(burst));
        Self { per_second, burst, buckets: Mutex::default(), refused: AtomicU64::new(0) }
    }

    /// Seconds to wait if the request is over the limit.
    pub fn check(&self, key: &str, now: Instant) -> Result<(), u64> {
        if self.per_second == 0.0 {
            return Ok(());
        }
        let burst = self.burst;
        let mut buckets = lock(&self.buckets);
        if !buckets.contains_key(key) {
            buckets.insert(key.to_owned(), Bucket { tokens: burst, filled: now });
        }
        let Some(bucket) = buckets.get_mut(key) else { return Ok(()) };
        let elapsed = now.saturating_duration_since(bucket.filled).as_secs_f64();
        bucket.tokens = (bucket.tokens + elapsed * self.per_second).min(burst);
        bucket.filled = now;
        if bucket.tokens < 1.0 {
            self.refused.fetch_add(1, Ordering::Relaxed);
            return Err(((1.0 - bucket.tokens) / self.per_second).ceil().max(1.0) as u64);
        }
        bucket.tokens -= 1.0;
        Ok(())
    }

    /// Takes more off the budget after a request that was expensive. The next
    /// requests wait until it is made up for.
    pub fn charge(&self, key: &str, requests: f64) {
        if self.per_second > 0.0
            && requests > 0.0
            && let Some(bucket) = lock(&self.buckets).get_mut(key)
        {
            bucket.tokens -= requests;
        }
    }

    /// Whether the budget is used up also without what this request has cost,
    /// which must not be the reason to refuse it.
    pub fn overdrawn(&self, key: &str, own: f64) -> bool {
        lock(&self.buckets).get(key).is_some_and(|bucket| bucket.tokens + own < 0.0)
    }
}

/// How many event streams of each project are open. 0 means no limit.
pub struct Streams {
    max: usize,
    open: Mutex<HashMap<String, usize>>,
}

/// One open stream.
pub struct Place {
    streams: Arc<Streams>,
    project: String,
}

impl Streams {
    pub fn new(max: usize) -> Arc<Self> {
        Arc::new(Self { max, open: Mutex::default() })
    }

    pub fn enter(self: &Arc<Self>, project: &str) -> Option<Place> {
        let mut all = lock(&self.open);
        let open = all.entry(project.to_owned()).or_default();
        if self.max > 0 && *open >= self.max {
            return None;
        }
        *open += 1;
        Some(Place { streams: self.clone(), project: project.to_owned() })
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut all = lock(&self.streams.open);
        if let Some(open) = all.get_mut(&self.project) {
            *open -= 1;
            if *open == 0 {
                all.remove(&self.project);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn keys_have_separate_budgets_that_refill() {
        let limit = RateLimit::new(2);
        let start = Instant::now();
        for _ in 0..4 {
            assert_eq!(limit.check("a", start), Ok(()));
        }
        assert_eq!(limit.check("a", start), Err(1));
        assert_eq!(limit.check("b", start), Ok(()));
        assert_eq!(limit.check("a", start + Duration::from_millis(500)), Ok(()));
        assert_eq!(limit.check("a", start + Duration::from_millis(500)), Err(1));
        assert_eq!(limit.refused.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn expensive_requests_use_up_more() {
        let limit = RateLimit::new(10);
        let start = Instant::now();
        assert_eq!(limit.check("a", start), Ok(()));
        limit.charge("a", 50.0);
        // 19 were left.
        assert!(limit.overdrawn("a", 30.0) && !limit.overdrawn("a", 50.0));
        assert!(!limit.overdrawn("b", 0.0));
        assert_eq!(limit.check("a", start), Err(4));
        assert_eq!(limit.check("a", start + Duration::from_secs(4)), Ok(()));
        assert_eq!(limit.check("b", start), Ok(()));
        RateLimit::new(0).charge("a", 1.0);
    }

    #[test]
    fn zero_means_no_limit() {
        let limit = RateLimit::new(0);
        assert!((0..10_000).all(|_| limit.check("a", Instant::now()).is_ok()));
    }
}
