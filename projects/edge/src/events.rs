//! Usage and experiment data on its way to the control plane.
//!
//! Buffers are bounded: when the control plane is unreachable for long, data
//! is dropped and counted. Flag evaluation is never affected.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::hash::Hash;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use biatec_proto::MAX_MESSAGE_BYTES;
use biatec_proto::clock::Clock;
use biatec_proto::sync::{
    EvaluationCount, Exposure, MetricEvent, ReportEventsRequest, RequestCount,
};
use prost::Message;

use crate::store::lock;

const MAX_EXPOSURES: usize = 100_000;
const MAX_METRICS: usize = 100_000;
/// Bytes of custom fields that wait. Projects share them: when they are full, events of the
/// project with the most are kept without their fields for those of the others.
const MAX_FIELD_BYTES: usize = 16 * 1024 * 1024;
/// Of each kind in one report.
const BATCH: usize = 8_000;
/// Much fewer for requests: every project with traffic is one of them, and the control
/// plane looks up and locks each project of a report, one after the other.
const BATCH_PROJECTS: usize = 200;
/// Of each kind as well, so that a report with long names stays below the limit
/// of a message: the upstream refuses a larger one, with the data of everybody.
const BATCH_BYTES: usize = MAX_MESSAGE_BYTES / 5;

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

    /// Keeps the first value of a key. Returns what was dropped, which may be the new one.
    fn add(&mut self, project: &str, key: K, value: V) -> Option<(K, V)> {
        let own = self.projects.get(project);
        if own.is_some_and(|own| own.contains_key(&key)) {
            return None;
        }
        let mut dropped = None;
        if self.len >= self.max {
            let own = own.map_or(0, HashMap::len);
            let Some(largest) = self.projects.values_mut().max_by_key(|p| p.len()) else {
                return Some((key, value));
            };
            if largest.len() <= own {
                return Some((key, value));
            }
            if let Some(victim) = largest.keys().next().cloned() {
                dropped = largest.remove_entry(&victim);
                self.len -= 1;
            }
        }
        self.projects.entry(project.to_owned()).or_default().insert(key, value);
        self.len += 1;
        dropped
    }

    /// Up to `max` entries, the same number of each project if there are more,
    /// and none after [`BATCH_BYTES`].
    fn take<M: Message>(&mut self, max: usize, mut message: impl FnMut(K, V) -> M) -> Vec<M> {
        let mut out = Vec::new();
        let mut bytes = 0;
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
                if bytes < BATCH_BYTES
                    && let Some(value) = own.remove(&key)
                {
                    out.push(message(key, value));
                    bytes += out.last().map_or(0, size);
                }
            }
        }
        self.projects.retain(|_, own| !own.is_empty());
        self.len -= out.len();
        out
    }
}

/// The custom fields of the waiting metrics, which have a limit of their bytes. Shared
/// like [`Shares`]: nobody can take the room of the fields of others.
struct Fields {
    max: usize,
    bytes: usize,
    projects: HashMap<String, Held>,
}

/// The fields of one project.
#[derive(Default)]
struct Held {
    bytes: usize,
    /// By the number of their metric.
    metrics: BTreeMap<u64, String>,
}

impl Fields {
    fn new(max: usize) -> Self {
        Self { max, bytes: 0, projects: HashMap::new() }
    }

    /// Returns how many metrics lose their fields, which may be this one.
    fn add(&mut self, project: &str, number: u64, json: String) -> u64 {
        if json.is_empty() {
            return 0;
        }
        let own = self.projects.get(project).map_or(0, |held| held.bytes);
        let mut lost = 0;
        while self.bytes + json.len() > self.max {
            let largest = self.projects.iter().max_by_key(|(_, held)| held.bytes);
            let Some((largest, _)) = largest.filter(|(_, held)| held.bytes > own) else {
                return lost + 1;
            };
            let largest = largest.clone();
            let oldest = self.projects.get(&largest).and_then(|h| h.metrics.keys().next().copied());
            let Some(oldest) = oldest else { return lost + 1 };
            self.remove(&largest, oldest);
            lost += 1;
        }
        self.bytes += json.len();
        let held = self.projects.entry(project.to_owned()).or_default();
        held.bytes += json.len();
        held.metrics.insert(number, json);
        lost
    }

    /// Empty when the metric has none.
    fn remove(&mut self, project: &str, number: u64) -> String {
        let Some(held) = self.projects.get_mut(project) else { return String::new() };
        let json = held.metrics.remove(&number).unwrap_or_default();
        held.bytes -= json.len();
        self.bytes -= json.len();
        if held.metrics.is_empty() {
            self.projects.remove(project);
        }
        json
    }
}

/// In a report, with its header.
fn size<M: Message>(entry: &M) -> usize {
    entry.encoded_len() + 8
}

struct Buffer {
    /// (experiment, unit, variant) to time of first exposure.
    exposures: Shares<(String, String, String), i64>,
    /// By a running number. Their custom fields are in `fields`.
    metrics: Shares<u64, MetricEvent>,
    next_metric: u64,
    fields: Fields,
    counts: HashMap<(String, String, String), u64>,
    /// Requests by project.
    requests: HashMap<String, u64>,
    /// Those taken from `requests` that no batch has had yet. All of them go before newer
    /// ones, so that no project waits for ever while others are busy.
    asked: VecDeque<(String, u64)>,
    /// Sent but not confirmed. Retried with the same id.
    pending: Option<ReportEventsRequest>,
    /// Whether the pending batch could not take all that was waiting.
    more: bool,
}

impl Default for Buffer {
    fn default() -> Self {
        Self {
            exposures: Shares::new(MAX_EXPOSURES),
            metrics: Shares::new(MAX_METRICS),
            next_metric: 0,
            fields: Fields::new(MAX_FIELD_BYTES),
            counts: HashMap::new(),
            requests: HashMap::new(),
            asked: VecDeque::new(),
            pending: None,
            more: false,
        }
    }
}

pub struct Events {
    clock: Arc<dyn Clock>,
    buffer: Mutex<Buffer>,
    pub dropped: AtomicU64,
}

/// One-way identifier, so that user names stay in the environment.
pub use biatec_proto::unit;

impl Events {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self { clock, buffer: Mutex::default(), dropped: AtomicU64::default() }
    }

    pub fn count(&self, project: &str, flag: &str, variant: Option<&str>) {
        let key = (project.to_owned(), flag.to_owned(), variant.unwrap_or_default().to_owned());
        *lock(&self.buffer).counts.entry(key).or_default() += 1;
    }

    /// One API request that was answered, which is what the hosted service bills.
    pub fn request(&self, project: &str) {
        let mut buffer = lock(&self.buffer);
        match buffer.requests.get_mut(project) {
            Some(count) => *count += 1,
            None => _ = buffer.requests.insert(project.to_owned(), 1),
        }
    }

    pub fn exposure(&self, project: &str, experiment_id: &str, unit: String, variant: &str) {
        let mut buffer = lock(&self.buffer);
        let key = (experiment_id.to_owned(), unit, variant.to_owned());
        if buffer.exposures.add(project, key, self.clock.unix_ms()).is_some() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// `fields_json` is what `biatec_proto::fields::write` gives.
    pub fn metric(
        &self,
        project: &str,
        name: String,
        unit: String,
        value: f64,
        fields_json: String,
    ) {
        let mut buffer = lock(&self.buffer);
        buffer.next_metric += 1;
        let number = buffer.next_metric;
        let metric = MetricEvent {
            project: project.to_owned(),
            name,
            unit,
            value,
            timestamp_ms: self.clock.unix_ms(),
            fields_json: String::new(),
        };
        let mut accepted = true;
        if let Some((gone, metric)) = buffer.metrics.add(project, number, metric) {
            buffer.fields.remove(&metric.project, gone);
            accepted = gone != number;
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
        if accepted {
            let lost = buffer.fields.add(project, number, fields_json);
            self.dropped.fetch_add(lost, Ordering::Relaxed);
        }
    }

    /// The next batch to deliver. The same batch is returned until confirmed.
    pub fn next_batch(&self) -> Option<ReportEventsRequest> {
        let mut buffer = lock(&self.buffer);
        if buffer.pending.is_none() {
            let exposures =
                buffer.exposures.take(BATCH, |(experiment_id, unit, variant), timestamp_ms| {
                    Exposure { experiment_id, unit, variant, timestamp_ms }
                });
            let Buffer { metrics, fields, .. } = &mut *buffer;
            let metrics = metrics.take(BATCH, |number, mut metric: MetricEvent| {
                metric.fields_json = fields.remove(&metric.project, number);
                metric
            });
            let mut evaluations = Vec::new();
            let mut bytes = 0;
            let counted: Vec<_> = buffer.counts.keys().take(BATCH).cloned().collect();
            for key in counted {
                if bytes >= BATCH_BYTES {
                    break;
                }
                let count = buffer.counts.remove(&key).unwrap_or_default();
                let (project, flag_key, variant) = key;
                evaluations.push(EvaluationCount { project, flag_key, variant, count });
                bytes += evaluations.last().map_or(0, size);
            }
            if buffer.asked.is_empty() {
                let asked = buffer.requests.drain().collect();
                buffer.asked = asked;
            }
            let due = buffer.asked.len().min(BATCH_PROJECTS);
            let requests: Vec<_> = buffer
                .asked
                .drain(..due)
                .map(|(project, count)| RequestCount { project, count })
                .collect();
            if exposures.is_empty()
                && metrics.is_empty()
                && evaluations.is_empty()
                && requests.is_empty()
            {
                return None;
            }
            buffer.more = !buffer.exposures.projects.is_empty()
                || !buffer.metrics.projects.is_empty()
                || !buffer.counts.is_empty()
                || !buffer.asked.is_empty();
            buffer.pending = Some(ReportEventsRequest {
                batch_id: uuid::Uuid::new_v4().to_string(),
                exposures,
                metrics,
                evaluations,
                requests,
            });
        }
        buffer.pending.clone()
    }

    /// The pending batch has arrived. Returns whether another one is due at once, because
    /// not all fitted into it. What came in since then can wait for the next time: with
    /// traffic there is always something.
    pub fn confirm(&self) -> bool {
        let mut buffer = lock(&self.buffer);
        buffer.pending = None;
        buffer.more
    }

    /// The upstream will never accept the pending batch. Its requests are billed, and
    /// cannot be why it was refused, so they go into another one, unless it has nothing
    /// else. Returns as `confirm` does.
    pub fn reject(&self) -> bool {
        self.dropped.fetch_add(1, Ordering::Relaxed);
        let mut buffer = lock(&self.buffer);
        let Some(batch) = buffer.pending.take() else { return false };
        let others = !batch.exposures.is_empty()
            || !batch.metrics.is_empty()
            || !batch.evaluations.is_empty();
        if others {
            for request in batch.requests {
                *buffer.requests.entry(request.project).or_default() += request.count;
            }
        }
        buffer.more
    }
}

#[cfg(test)]
pub mod tests {
    use std::sync::atomic::AtomicI64;

    use biatec_proto::fields;

    use super::*;

    /// In milliseconds. Stands still until a test sets it.
    #[derive(Default)]
    pub struct Stopped(pub AtomicI64);

    impl Clock for Stopped {
        fn unix_ms(&self) -> i64 {
            self.0.load(Ordering::Relaxed)
        }
    }

    impl Default for Events {
        fn default() -> Self {
            Self::new(Arc::new(Stopped::default()))
        }
    }

    #[test]
    fn the_first_exposure_and_every_metric_have_their_time() {
        let clock = Arc::new(Stopped::default());
        let events = Events::new(clock.clone());
        for time in [1_000, 2_000] {
            clock.0.store(time, Ordering::Relaxed);
            events.exposure("p", "e", unit("p", "u"), "on");
            events.metric("p", "m".into(), unit("p", "u"), 1.0, String::new());
        }
        let batch = events.next_batch().unwrap();
        assert_eq!(batch.exposures.iter().map(|e| e.timestamp_ms).collect::<Vec<_>>(), [1_000]);
        let mut metrics: Vec<_> = batch.metrics.iter().map(|m| m.timestamp_ms).collect();
        metrics.sort();
        assert_eq!(metrics, [1_000, 2_000]);
    }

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
    fn requests_are_counted_by_project() {
        let events = Events::default();
        for project in ["a", "b", "a"] {
            events.request(project);
        }
        let mut requests = events.next_batch().unwrap().requests;
        requests.sort_by(|a, b| a.project.cmp(&b.project));
        let counts: Vec<_> = requests.iter().map(|r| (r.project.as_str(), r.count)).collect();
        assert_eq!(counts, [("a", 2), ("b", 1)]);
        events.confirm();
        assert!(events.next_batch().is_none());
    }

    #[test]
    fn what_comes_in_while_a_batch_is_sent_waits() {
        let events = Events::default();
        events.request("a");
        events.next_batch().unwrap();
        events.request("a");
        assert!(!events.confirm());
        events.next_batch().unwrap();
        events.confirm();
        for i in 0..=BATCH_PROJECTS {
            events.request(&i.to_string());
        }
        let first = events.next_batch().unwrap();
        // All that waits goes before what comes in now, also of the same projects.
        for i in 0..=BATCH_PROJECTS {
            events.request(&i.to_string());
        }
        assert!(events.confirm());
        let second = events.next_batch().unwrap();
        assert_eq!(second.requests.len(), 1);
        assert!(!first.requests.contains(&second.requests[0]));
        assert!(!events.confirm());
    }

    #[test]
    fn a_refused_batch_keeps_its_requests_once() {
        let events = Events::default();
        events.request("a");
        events.metric("a", "m".into(), "u".into(), 1.0, String::new());
        let first = events.next_batch().unwrap();
        events.reject();
        let second = events.next_batch().unwrap();
        assert_ne!(second.batch_id, first.batch_id);
        assert_eq!((second.metrics.len(), second.requests[0].count), (0, 1));
        // With nothing else in it, the requests may be why: no batch is sent for ever.
        events.reject();
        assert!(events.next_batch().is_none());
        assert_eq!(events.dropped.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn buffer_is_bounded() {
        let events = Events::default();
        for i in 0..MAX_METRICS + 5 {
            events.metric("p", "m".into(), i.to_string(), 1.0, String::new());
        }
        assert_eq!(events.dropped.load(Ordering::Relaxed), 5);
        assert_eq!(events.next_batch().unwrap().metrics.len(), BATCH);
    }

    #[test]
    fn long_names_do_not_make_a_report_too_large() {
        let events = Events::default();
        let long = |i: usize| format!("{i:0>200}");
        for i in 0..BATCH {
            events.count(&long(0), &long(i), Some(&long(1)));
            events.metric(&long(0), long(1), long(i), 1.0, "x".repeat(fields::MAX_BYTES));
            events.exposure(&long(0), &long(0), long(i), &long(1));
            events.request(&long(i));
        }
        let (mut counts, mut metrics, mut exposures, mut requests) = (0, 0, 0, 0);
        while let Some(batch) = events.next_batch() {
            assert!(batch.encoded_len() < MAX_MESSAGE_BYTES);
            counts += batch.evaluations.len();
            metrics += batch.metrics.len();
            exposures += batch.exposures.len();
            requests += batch.requests.len();
            events.confirm();
        }
        assert_eq!((counts, metrics, exposures, requests), (BATCH, BATCH, BATCH, BATCH));
    }

    #[test]
    fn custom_fields_that_wait_are_bounded() {
        let events = Events::default();
        let fields = "x".repeat(fields::MAX_BYTES);
        let most = MAX_FIELD_BYTES / fields::MAX_BYTES;
        for i in 0..most + 1 {
            events.metric("p", "m".into(), i.to_string(), 1.0, fields.clone());
        }
        assert_eq!(events.dropped.load(Ordering::Relaxed), 1);
        let (mut all, mut with) = (0, 0);
        while let Some(batch) = events.next_batch() {
            assert!(batch.encoded_len() < MAX_MESSAGE_BYTES);
            all += batch.metrics.len();
            with += batch.metrics.iter().filter(|m| !m.fields_json.is_empty()).count();
            events.confirm();
        }
        assert_eq!((all, with), (most + 1, most));
        // What was sent makes room again.
        events.metric("p", "m".into(), "u".into(), 1.0, fields.clone());
        assert_eq!(events.next_batch().unwrap().metrics[0].fields_json, fields);
    }

    #[test]
    fn a_busy_project_does_not_take_the_fields_of_others() {
        let events = Events::default();
        let fields = "x".repeat(fields::MAX_BYTES);
        let most = MAX_FIELD_BYTES / fields::MAX_BYTES;
        for i in 0..most {
            events.metric("busy", "m".into(), i.to_string(), 1.0, fields.clone());
        }
        for i in 0..100 {
            events.metric("quiet", "m".into(), i.to_string(), 1.0, fields.clone());
        }
        // The busy one gets no more, and lost some of its own for the quiet one.
        events.metric("busy", "m".into(), "more".into(), 1.0, fields.clone());
        assert_eq!(events.dropped.load(Ordering::Relaxed), 101);
        let (mut all, mut busy, mut quiet) = (0, 0, 0);
        while let Some(batch) = events.next_batch() {
            all += batch.metrics.len();
            for metric in batch.metrics.iter().filter(|m| !m.fields_json.is_empty()) {
                match metric.project.as_str() {
                    "busy" => busy += 1,
                    _ => quiet += 1,
                }
            }
            events.confirm();
        }
        assert_eq!((all, busy, quiet), (most + 101, most - 100, 100));
        let buffer = lock(&events.buffer);
        assert!(buffer.fields.bytes == 0 && buffer.fields.projects.is_empty());
    }

    #[test]
    fn a_busy_project_does_not_push_out_the_data_of_others() {
        let events = Events::default();
        for i in 0..MAX_METRICS {
            events.metric("busy", "m".into(), i.to_string(), 1.0, String::new());
            events.exposure("busy", "b", i.to_string(), "on");
        }
        for i in 0..100 {
            events.metric("quiet", "m".into(), i.to_string(), 1.0, String::new());
            events.exposure("quiet", "q", i.to_string(), "on");
        }
        // One of the busy project was dropped for each of them.
        assert_eq!(events.dropped.load(Ordering::Relaxed), 200);
        events.metric("busy", "m".into(), "more".into(), 1.0, String::new());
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
