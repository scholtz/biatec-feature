//! Usage and experiment data on its way to the control plane.
//!
//! Buffers are bounded: when the control plane is unreachable for long, data
//! is dropped and counted. Flag evaluation is never affected.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use biatec_proto::sha256;
use biatec_proto::sync::{EvaluationCount, Exposure, MetricEvent, ReportEventsRequest};

use crate::store::lock;

const MAX_EXPOSURES: usize = 100_000;
const MAX_METRICS: usize = 100_000;
/// Keeps one report well below the gRPC message limit.
const BATCH: usize = 20_000;

#[derive(Default)]
struct Buffer {
    /// (experiment, unit, variant) to time of first exposure.
    exposures: HashMap<(String, String, String), i64>,
    metrics: Vec<MetricEvent>,
    counts: HashMap<(String, String, String), u64>,
    /// Sent but not confirmed. Retried with the same id.
    pending: Option<ReportEventsRequest>,
}

#[derive(Default)]
pub struct Events {
    buffer: Mutex<Buffer>,
    pub dropped: AtomicU64,
}

/// One-way identifier, so that user names stay in the environment.
pub fn unit(project: &str, targeting_key: &str) -> String {
    let hash = sha256(format!("{project}\0{targeting_key}"));
    hash[..16].iter().map(|b| format!("{b:02x}")).collect()
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

impl Events {
    pub fn count(&self, project: &str, flag: &str, variant: Option<&str>) {
        let key = (project.to_owned(), flag.to_owned(), variant.unwrap_or_default().to_owned());
        *lock(&self.buffer).counts.entry(key).or_default() += 1;
    }

    pub fn exposure(&self, experiment_id: &str, unit: String, variant: &str) {
        let mut buffer = lock(&self.buffer);
        let key = (experiment_id.to_owned(), unit, variant.to_owned());
        if buffer.exposures.len() < MAX_EXPOSURES || buffer.exposures.contains_key(&key) {
            buffer.exposures.entry(key).or_insert_with(now_ms);
        } else {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn metric(&self, project: &str, name: String, unit: String, value: f64) {
        let mut buffer = lock(&self.buffer);
        if buffer.metrics.len() < MAX_METRICS {
            let project = project.to_owned();
            buffer.metrics.push(MetricEvent { project, name, unit, value, timestamp_ms: now_ms() });
        } else {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The next batch to deliver. The same batch is returned until confirmed.
    pub fn next_batch(&self) -> Option<ReportEventsRequest> {
        let mut buffer = lock(&self.buffer);
        if buffer.pending.is_none() {
            let keys: Vec<_> = buffer.exposures.keys().take(BATCH).cloned().collect();
            let exposures: Vec<_> = keys
                .into_iter()
                .filter_map(|key| {
                    let timestamp_ms = buffer.exposures.remove(&key)?;
                    let (experiment_id, unit, variant) = key;
                    Some(Exposure { experiment_id, unit, variant, timestamp_ms })
                })
                .collect();
            let take = buffer.metrics.len().min(BATCH);
            let metrics: Vec<_> = buffer.metrics.drain(..take).collect();
            let evaluations: Vec<_> = std::mem::take(&mut buffer.counts)
                .into_iter()
                .map(|((project, flag_key, variant), count)| EvaluationCount {
                    project,
                    flag_key,
                    variant,
                    count,
                })
                .collect();
            if exposures.is_empty() && metrics.is_empty() && evaluations.is_empty() {
                return None;
            }
            buffer.pending = Some(ReportEventsRequest {
                batch_id: uuid::Uuid::new_v4().to_string(),
                exposures,
                metrics,
                evaluations,
            });
        }
        buffer.pending.clone()
    }

    pub fn confirm(&self) {
        lock(&self.buffer).pending = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batches_are_retried_unchanged_until_confirmed() {
        let events = Events::default();
        assert!(events.next_batch().is_none());
        events.count("p", "f", Some("on"));
        events.count("p", "f", Some("on"));
        events.exposure("e", unit("p", "u"), "on");
        events.exposure("e", unit("p", "u"), "on");
        let first = events.next_batch().unwrap();
        assert_eq!((first.exposures.len(), first.evaluations[0].count), (1, 2));

        events.count("p", "f", Some("off"));
        assert_eq!(events.next_batch().unwrap(), first);
        events.confirm();
        let second = events.next_batch().unwrap();
        assert_ne!(second.batch_id, first.batch_id);
        assert_eq!(second.evaluations[0].variant, "off");
    }

    #[test]
    fn buffer_is_bounded() {
        let events = Events::default();
        for i in 0..MAX_METRICS + 5 {
            events.metric("p", "m".into(), i.to_string(), 1.0);
        }
        assert_eq!(events.dropped.load(Ordering::Relaxed), 5);
        assert_eq!(events.next_batch().unwrap().metrics.len(), BATCH);
    }
}
