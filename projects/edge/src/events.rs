//! Usage and experiment data on its way to the control plane.
//!
//! Buffers are bounded: when the control plane is unreachable for long, data
//! is dropped and counted. Flag evaluation is never affected.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use biatec_proto::sha256;
use biatec_proto::sync::{EvaluationCount, Exposure, MetricEvent, ReportEventsRequest};

use crate::store::lock;

const MAX_EXPOSURES: usize = 100_000;
const MAX_METRICS: usize = 100_000;
/// Of each kind in one report. An entry has a few names of at most 100 bytes
/// each, so a report stays below the limit of a gRPC message.
const BATCH: usize = 8_000;

/// Entries of all projects. When it is full, the project with the most entries
/// loses one for each new entry of another project, so nobody can push out the
/// data of others.
struct Shares<K, V> {
    max: usize,
    len: usize,
    projects: HashMap<String, HashMap<K, V>>,
}

impl<K: Eq + Hash + Clone, V> Shares<K, V> {
    fn new(max: usize) -> Self {
        Self { max, len: 0, projects: HashMap::new() }
    }

    /// Keeps the first value of a key. Returns whether something was dropped.
    fn add(&mut self, project: &str, key: K, value: V) -> bool {
        let own = self.projects.get(project);
        if own.is_some_and(|own| own.contains_key(&key)) {
            return false;
        }
        let full = self.len >= self.max;
        if full {
            let own = own.map_or(0, HashMap::len);
            let Some(largest) = self.projects.values_mut().max_by_key(|p| p.len()) else {
                return true;
            };
            if largest.len() <= own {
                return true;
            }
            if let Some(victim) = largest.keys().next().cloned() {
                largest.remove(&victim);
                self.len -= 1;
            }
        }
        self.projects.entry(project.to_owned()).or_default().insert(key, value);
        self.len += 1;
        full
    }

    /// Up to `max` entries, the same number of each project if there are more.
    fn take(&mut self, max: usize) -> Vec<(String, K, V)> {
        let mut out = Vec::new();
        // The smallest first, what they do not need is left for the others.
        let mut order: Vec<_> =
            self.projects.iter().map(|(p, own)| (own.len(), p.clone())).collect();
        order.sort();
        let mut waiting = order.len();
        for (_, project) in order {
            let share = (max - out.len()).div_ceil(waiting);
            waiting -= 1;
            let Some(own) = self.projects.get_mut(&project) else { continue };
            let keys: Vec<K> = own.keys().take(share).cloned().collect();
            for key in keys {
                if let Some(value) = own.remove(&key) {
                    out.push((project.clone(), key, value));
                }
            }
        }
        self.projects.retain(|_, own| !own.is_empty());
        self.len -= out.len();
        out
    }
}

struct Buffer {
    /// (experiment, unit, variant) to time of first exposure.
    exposures: Shares<(String, String, String), i64>,
    /// By a running number.
    metrics: Shares<u64, MetricEvent>,
    next_metric: u64,
    counts: HashMap<(String, String, String), u64>,
    /// Sent but not confirmed. Retried with the same id.
    pending: Option<ReportEventsRequest>,
}

impl Default for Buffer {
    fn default() -> Self {
        Self {
            exposures: Shares::new(MAX_EXPOSURES),
            metrics: Shares::new(MAX_METRICS),
            next_metric: 0,
            counts: HashMap::new(),
            pending: None,
        }
    }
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

    pub fn exposure(&self, project: &str, experiment_id: &str, unit: String, variant: &str) {
        let mut buffer = lock(&self.buffer);
        let key = (experiment_id.to_owned(), unit, variant.to_owned());
        if buffer.exposures.add(project, key, now_ms()) {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn metric(&self, project: &str, name: String, unit: String, value: f64) {
        let mut buffer = lock(&self.buffer);
        buffer.next_metric += 1;
        let number = buffer.next_metric;
        let metric =
            MetricEvent { project: project.to_owned(), name, unit, value, timestamp_ms: now_ms() };
        if buffer.metrics.add(project, number, metric) {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The next batch to deliver. The same batch is returned until confirmed.
    pub fn next_batch(&self) -> Option<ReportEventsRequest> {
        let mut buffer = lock(&self.buffer);
        if buffer.pending.is_none() {
            let exposures: Vec<_> = buffer
                .exposures
                .take(BATCH)
                .into_iter()
                .map(|(_, (experiment_id, unit, variant), timestamp_ms)| Exposure {
                    experiment_id,
                    unit,
                    variant,
                    timestamp_ms,
                })
                .collect();
            let metrics: Vec<_> =
                buffer.metrics.take(BATCH).into_iter().map(|(_, _, metric)| metric).collect();
            let counted: Vec<_> = buffer.counts.keys().take(BATCH).cloned().collect();
            let evaluations: Vec<_> = counted
                .into_iter()
                .filter_map(|key| buffer.counts.remove_entry(&key))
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
        events.exposure("p", "e", unit("p", "u"), "on");
        events.exposure("p", "e", unit("p", "u"), "on");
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

    #[test]
    fn a_busy_project_does_not_push_out_the_data_of_others() {
        let events = Events::default();
        for i in 0..MAX_METRICS {
            events.metric("busy", "m".into(), i.to_string(), 1.0);
            events.exposure("busy", "b", i.to_string(), "on");
        }
        for i in 0..100 {
            events.metric("quiet", "m".into(), i.to_string(), 1.0);
            events.exposure("quiet", "q", i.to_string(), "on");
        }
        // One of the busy project was dropped for each of them.
        assert_eq!(events.dropped.load(Ordering::Relaxed), 200);
        events.metric("busy", "m".into(), "more".into(), 1.0);
        assert_eq!(events.dropped.load(Ordering::Relaxed), 201);
        let batch = events.next_batch().unwrap();
        assert_eq!((batch.metrics.len(), batch.exposures.len()), (BATCH, BATCH));
        assert_eq!(batch.metrics.iter().filter(|m| m.project == "quiet").count(), 100);
        assert_eq!(batch.exposures.iter().filter(|e| e.experiment_id == "q").count(), 100);
        // Everything that is left arrives.
        let mut rest = 0;
        loop {
            events.confirm();
            let Some(batch) = events.next_batch() else { break };
            rest += batch.metrics.len();
        }
        assert_eq!(rest, MAX_METRICS - BATCH);
    }
}
