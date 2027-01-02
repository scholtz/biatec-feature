//! Which of the events that edges send are stored.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use biatec_proto::fields;
use biatec_proto::sync::{
    EvaluationCount, Exposure, MetricEvent, ReportEventsRequest, RequestCount,
};
use uuid::Uuid;

use crate::auth::OPERATOR;
use crate::db::{
    self, NewExposure, NewMetric, NewRequests, NewUsage, Report, RunningExperiment, Telemetry,
};
use crate::limits::EVENTS_PER_DAY;

/// Evaluations that one batch can add to a variant. No real edge has so many, and a faulty
/// one must not bring the sum of a day to where it cannot grow any more.
const MAX_COUNT: i64 = u32::MAX as i64;

/// Bytes of the name of a unit. An index of a database has a limit too, and one long name
/// must not cost all others in its batch.
const MAX_UNIT: usize = 700;

/// Bytes of the longest key of a project, with the key of its organization.
const MAX_PROJECT: usize = 201;

/// Whether every database can store it. PostgreSQL knows no NUL.
fn fits(text: &str, bytes: usize) -> bool {
    text.len() <= bytes && !text.contains('\0')
}

/// Everything of a batch, or nothing. An edge repeats a batch until it gets an answer,
/// and each counts once.
pub async fn store(
    telemetry: &dyn Telemetry,
    batch: Uuid,
    environment: &str,
    request: ReportEventsRequest,
) -> db::Result<()> {
    let mut report = telemetry.report().await?;
    if !report.is_new(batch).await? {
        return Ok(());
    }
    let ReportEventsRequest { exposures, metrics, evaluations, requests, .. } = request;
    let experiments: BTreeSet<Uuid> =
        exposures.iter().filter_map(|e| e.experiment_id.parse().ok()).collect();
    let experiments: Vec<Uuid> = experiments.into_iter().collect();
    let exposed = report.projects_of_experiments(&experiments).await?;

    // Projects whose exposures or metrics may be stored, and all that are mentioned.
    let mut counted: BTreeSet<&str> = exposed.iter().map(String::as_str).collect();
    counted.extend(metrics.iter().map(|m| m.project.as_str()));
    let mut mentioned = counted.clone();
    mentioned.extend(evaluations.iter().map(|e| e.project.as_str()));
    mentioned.extend(requests.iter().map(|r| r.project.as_str()));

    // The deletion of a project takes its row first, and then those below.
    // A name that no project can have must not cost the whole batch.
    let mentioned: Vec<&str> =
        mentioned.into_iter().filter(|project| fits(project, MAX_PROJECT)).collect();
    let owners = report.keep_projects(&mentioned).await?;
    // In one order, so that the reports of two edges cannot wait for each other in a circle.
    let limited: Vec<&str> = counted
        .into_iter()
        .filter(|project| owners.get(*project).is_some_and(|owner| owner != OPERATOR))
        .collect();
    let mut room = Room::new(report.stored_today(&limited).await?);

    let known: Vec<&str> = owners.keys().map(String::as_str).collect();
    let running = report.running_experiments(&known, environment).await?;
    let exposures = exposures_to_store(&mut *report, &running, exposures, &mut room).await?;
    if !exposures.is_empty() {
        report.add_exposures(&exposures).await?;
    }
    let metrics = metrics_to_store(&running, metrics, &mut room);
    if !metrics.is_empty() {
        report.add_metrics(environment, &metrics).await?;
    }
    if !room.added.is_empty() {
        report.count_stored(&room.added).await?;
    }
    let usage = usage_to_store(evaluations, |project| owners.contains_key(project));
    if !usage.is_empty() {
        report.add_usage(environment, &usage).await?;
    }
    let requests = requests_to_store(requests, &owners);
    if !requests.is_empty() {
        report.add_requests(&requests).await?;
    }
    report.commit().await
}

/// One for each project that exists, in order.
fn requests_to_store(
    requests: Vec<RequestCount>,
    owners: &BTreeMap<String, String>,
) -> Vec<NewRequests> {
    let mut counts: BTreeMap<String, i64> = BTreeMap::new();
    for r in requests {
        let count = counts.entry(r.project).or_default();
        *count = count.saturating_add_unsigned(r.count).min(MAX_COUNT);
    }
    let requests = counts.into_iter().filter_map(|(project, count)| {
        let organization = owners.get(&project)?.clone();
        Some(NewRequests { organization, project, count })
    });
    requests.collect()
}

/// How many more events the projects with a limit may store today.
struct Room {
    left: BTreeMap<String, i64>,
    added: BTreeMap<String, i64>,
}

impl Room {
    fn new(stored: BTreeMap<String, i64>) -> Self {
        let left = stored.into_iter().map(|(project, n)| (project, EVENTS_PER_DAY - n));
        Self { left: left.collect(), added: BTreeMap::new() }
    }

    fn take(&mut self, project: &str) -> bool {
        let Some(left) = self.left.get_mut(project) else { return true };
        if *left <= 0 {
            return false;
        }
        *left -= 1;
        *self.added.entry(project.to_owned()).or_default() += 1;
        true
    }
}

/// Only of variants that a running experiment has. One for each unit, in order.
async fn exposures_to_store(
    report: &mut dyn Report,
    running: &[RunningExperiment],
    events: Vec<Exposure>,
    room: &mut Room,
) -> db::Result<Vec<NewExposure>> {
    let running: BTreeMap<Uuid, &RunningExperiment> = running.iter().map(|e| (e.id, e)).collect();
    let mut units: BTreeMap<(Uuid, String), NewExposure> = BTreeMap::new();
    for event in events {
        let Ok(experiment) = event.experiment_id.parse::<Uuid>() else { continue };
        if !running.get(&experiment).is_some_and(|e| e.variants.contains(&event.variant))
            || !fits(&event.unit, MAX_UNIT)
        {
            continue;
        }
        match units.entry((experiment, event.unit.clone())) {
            Entry::Vacant(entry) => {
                entry.insert(NewExposure {
                    experiment,
                    unit: event.unit,
                    variant: event.variant,
                    multiple: false,
                    first_at: event.timestamp_ms,
                });
            }
            // A batch may show one unit two variants.
            Entry::Occupied(mut entry) => {
                let seen = entry.get_mut();
                seen.multiple |= seen.variant != event.variant;
                if event.timestamp_ms < seen.first_at {
                    (seen.first_at, seen.variant) = (event.timestamp_ms, event.variant);
                }
            }
        }
    }
    if units.is_empty() {
        return Ok(vec![]);
    }
    // Edges repeat what is stored already. Only new units need room.
    let keys: Vec<(Uuid, &str)> = units.keys().map(|(id, unit)| (*id, unit.as_str())).collect();
    let known = report.exposed(&keys).await?;
    units.retain(|key, _| {
        known.contains(key) || running.get(&key.0).is_some_and(|e| room.take(&e.project))
    });
    Ok(units.into_values().collect())
}

/// Only those that a running experiment uses. The oldest first.
fn metrics_to_store(
    running: &[RunningExperiment],
    mut events: Vec<MetricEvent>,
    room: &mut Room,
) -> Vec<NewMetric> {
    let used: BTreeSet<(&str, &str)> = running
        .iter()
        .flat_map(|e| e.events.iter().map(|event| (e.project.as_str(), event.as_str())))
        .collect();
    events.retain(|m| used.contains(&(m.project.as_str(), m.name.as_str())));
    events.retain(|m| fits(&m.unit, MAX_UNIT) && m.value.is_finite());
    events.sort_by_key(|m| m.timestamp_ms);
    events.retain(|m| room.take(&m.project));
    let metric = |m: MetricEvent| NewMetric {
        project: m.project,
        name: m.name,
        unit: m.unit,
        value: m.value,
        at: m.timestamp_ms,
        // Checked again, because an edge may be faulty: the event counts without them.
        fields: Some(m.fields_json).filter(|json| !json.is_empty() && fields::valid(json)),
    };
    events.into_iter().map(metric).collect()
}

/// One for each project, flag and variant, in order.
fn usage_to_store(
    evaluations: Vec<EvaluationCount>,
    exists: impl Fn(&str) -> bool,
) -> Vec<NewUsage> {
    let mut counts: BTreeMap<(String, String, String), i64> = BTreeMap::new();
    // As long as the keys of flags and the names of variants can be.
    let valid = |e: &EvaluationCount| fits(&e.flag_key, 200) && fits(&e.variant, 100);
    for e in evaluations.into_iter().filter(|e| exists(&e.project) && valid(e)) {
        let count = counts.entry((e.project, e.flag_key, e.variant)).or_default();
        *count = count.saturating_add_unsigned(e.count).min(MAX_COUNT);
    }
    let usage = |((project, flag, variant), count)| NewUsage { project, flag, variant, count };
    counts.into_iter().map(usage).collect()
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;

    use super::*;
    use crate::db::{EdgeStatus, Result, UnitOfWork};

    const EXPERIMENT: Uuid = Uuid::from_u128(1);

    /// What a batch would change.
    #[derive(Debug, Default, Clone)]
    struct Stored {
        batches: BTreeSet<Uuid>,
        today: BTreeMap<String, i64>,
        exposures: Vec<NewExposure>,
        metrics: Vec<NewMetric>,
        usage: Vec<NewUsage>,
        requests: Vec<NewRequests>,
    }

    /// The projects `shop` of the operator and `acme.web` of an organization with limits.
    /// The experiment is in the second one.
    #[derive(Default)]
    struct Memory(Arc<Mutex<Stored>>);

    impl Memory {
        async fn send(&self, batch: u128, request: ReportEventsRequest) -> Stored {
            store(self, Uuid::from_u128(batch), "production", request).await.unwrap();
            self.0.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl Telemetry for Memory {
        async fn report(&self) -> Result<Box<dyn Report>> {
            let state = self.0.lock().unwrap().clone();
            Ok(Box::new(Batch { state, target: self.0.clone() }))
        }

        async fn save_status(&self, _: &EdgeStatus) -> Result<()> {
            unreachable!()
        }
    }

    struct Batch {
        state: Stored,
        target: Arc<Mutex<Stored>>,
    }

    #[async_trait]
    impl UnitOfWork for Batch {
        async fn commit(self: Box<Self>) -> Result<()> {
            *self.target.lock().unwrap() = self.state;
            Ok(())
        }

        async fn rollback(self: Box<Self>) -> Result<()> {
            Ok(())
        }
    }

    #[async_trait]
    impl Report for Batch {
        async fn is_new(&mut self, batch: Uuid) -> Result<bool> {
            Ok(self.state.batches.insert(batch))
        }

        async fn projects_of_experiments(&mut self, experiments: &[Uuid]) -> Result<Vec<String>> {
            Ok(experiments
                .iter()
                .filter(|e| **e == EXPERIMENT)
                .map(|_| "acme.web".into())
                .collect())
        }

        async fn keep_projects(&mut self, projects: &[&str]) -> Result<BTreeMap<String, String>> {
            assert!(projects.is_sorted());
            assert!(projects.iter().all(|project| fits(project, MAX_PROJECT)), "{projects:?}");
            let all = [("shop", OPERATOR), ("acme.web", "acme")];
            let known = all.into_iter().filter(|(key, _)| projects.contains(key));
            Ok(known.map(|(key, owner)| (key.into(), owner.into())).collect())
        }

        async fn stored_today(&mut self, projects: &[&str]) -> Result<BTreeMap<String, i64>> {
            assert!(!projects.contains(&"shop"), "the operator has no limits");
            let count = |project: &&str| self.state.today.get(*project).copied().unwrap_or(0);
            Ok(projects.iter().map(|project| ((*project).into(), count(project))).collect())
        }

        async fn count_stored(&mut self, added: &BTreeMap<String, i64>) -> Result<()> {
            for (project, n) in added {
                *self.state.today.entry(project.clone()).or_default() += n;
            }
            Ok(())
        }

        async fn running_experiments(
            &mut self,
            projects: &[&str],
            _: &str,
        ) -> Result<Vec<RunningExperiment>> {
            let experiment = RunningExperiment {
                id: EXPERIMENT,
                project: "acme.web".into(),
                variants: vec!["on".into(), "off".into()],
                events: vec!["buy".into()],
            };
            Ok(projects.contains(&"acme.web").then_some(experiment).into_iter().collect())
        }

        async fn exposed(&mut self, units: &[(Uuid, &str)]) -> Result<BTreeSet<(Uuid, String)>> {
            let stored = self.state.exposures.iter().map(|e| (e.experiment, e.unit.clone()));
            Ok(stored.filter(|(id, unit)| units.contains(&(*id, unit.as_str()))).collect())
        }

        async fn add_exposures(&mut self, exposures: &[NewExposure]) -> Result<()> {
            self.state.exposures.extend_from_slice(exposures);
            Ok(())
        }

        async fn add_metrics(&mut self, _: &str, metrics: &[NewMetric]) -> Result<()> {
            self.state.metrics.extend_from_slice(metrics);
            Ok(())
        }

        async fn add_usage(&mut self, _: &str, usage: &[NewUsage]) -> Result<()> {
            self.state.usage.extend_from_slice(usage);
            Ok(())
        }

        async fn add_requests(&mut self, requests: &[NewRequests]) -> Result<()> {
            self.state.requests.extend_from_slice(requests);
            Ok(())
        }
    }

    fn exposure(unit: &str, variant: &str, timestamp_ms: i64) -> Exposure {
        let (unit, variant) = (unit.into(), variant.into());
        Exposure { experiment_id: EXPERIMENT.to_string(), unit, variant, timestamp_ms }
    }

    fn metric(project: &str, name: &str, timestamp_ms: i64) -> MetricEvent {
        let (project, name) = (project.into(), name.into());
        let (unit, fields_json) = ("u".into(), String::new());
        MetricEvent { project, name, unit, value: 1.0, timestamp_ms, fields_json }
    }

    fn evaluation(project: &str, count: u64) -> EvaluationCount {
        let (project, flag_key, variant) = (project.into(), "f".into(), "on".into());
        EvaluationCount { project, flag_key, variant, count }
    }

    #[tokio::test]
    async fn a_batch_counts_once() {
        let memory = Memory::default();
        let evaluations = vec![evaluation("shop", 2), evaluation("gone", 9), evaluation("shop", 3)];
        let request = ReportEventsRequest { evaluations, ..Default::default() };
        memory.send(1, request.clone()).await;
        let stored = memory.send(1, request).await;
        assert_eq!(stored.usage.len(), 1);
        assert_eq!((stored.usage[0].project.as_str(), stored.usage[0].count), ("shop", 5));
        let evaluations = vec![evaluation("shop", u64::MAX), evaluation("shop", 1)];
        let request = ReportEventsRequest { evaluations, ..Default::default() };
        assert_eq!(memory.send(2, request).await.usage[1].count, MAX_COUNT);
    }

    #[tokio::test]
    async fn requests_count_for_the_organization_of_their_project() {
        let asked = |project: &str, count| RequestCount { project: project.into(), count };
        let requests =
            vec![asked("shop", 1), asked("gone", 7), asked("acme.web", 2), asked("shop", 4)];
        let request = ReportEventsRequest { requests, ..Default::default() };
        let memory = Memory::default();
        memory.send(1, request.clone()).await;
        let stored = memory.send(1, request).await.requests;
        let rows: Vec<_> =
            stored.iter().map(|r| (&*r.organization, &*r.project, r.count)).collect();
        assert_eq!(rows, [("acme", "acme.web", 2), (OPERATOR, "shop", 5)]);
    }

    #[tokio::test]
    async fn a_unit_has_one_exposure() {
        let mut other = exposure("a", "on", 1);
        other.experiment_id = "of the next version".into();
        let exposures = vec![
            exposure("a", "on", 5),
            exposure("a", "off", 3),
            exposure("b", "on", 4),
            exposure("b", "on", 2),
            exposure("c", "unknown", 1),
            other,
        ];
        let request = ReportEventsRequest { exposures, ..Default::default() };
        let stored = Memory::default().send(1, request).await.exposures;
        let rows: Vec<_> =
            stored.iter().map(|e| (&*e.unit, &*e.variant, e.multiple, e.first_at)).collect();
        assert_eq!(rows, [("a", "off", true, 3), ("b", "on", false, 2)]);
    }

    #[tokio::test]
    async fn only_new_events_of_others_need_room() {
        let memory = Memory::default();
        let known = ReportEventsRequest {
            exposures: vec![exposure("known", "on", 1)],
            ..Default::default()
        };
        memory.send(1, known).await;
        memory.0.lock().unwrap().today.insert("acme.web".into(), EVENTS_PER_DAY - 2);
        let request = ReportEventsRequest {
            exposures: vec![exposure("known", "on", 1), exposure("new", "on", 1)],
            // The oldest one gets the last place.
            metrics: vec![
                metric("acme.web", "buy", 3),
                metric("acme.web", "buy", 2),
                metric("acme.web", "unused", 1),
                metric("shop", "buy", 1),
            ],
            ..Default::default()
        };
        let stored = memory.send(2, request).await;
        let units: Vec<_> = stored.exposures[1..].iter().map(|e| e.unit.as_str()).collect();
        assert_eq!(units, ["known", "new"]);
        assert_eq!(stored.metrics.iter().map(|m| m.at).collect::<Vec<_>>(), [2]);
        assert_eq!(stored.today["acme.web"], EVENTS_PER_DAY);
    }

    #[tokio::test]
    async fn custom_fields_are_kept_within_the_limits() {
        let with =
            |fields: &str| MetricEvent { fields_json: fields.into(), ..metric("shop", "buy", 1) };
        let long = format!("{{\"a\":\"{}\"}}", "x".repeat(fields::MAX_BYTES));
        let metrics = vec![with("{\"a\":1}"), with(""), with(&long), with("no JSON"), with("[1]")];
        let running = [RunningExperiment {
            id: EXPERIMENT,
            project: "shop".into(),
            variants: vec![],
            events: vec!["buy".into()],
        }];
        let mut room = Room::new(BTreeMap::new());
        let stored = metrics_to_store(&running, metrics, &mut room);
        let fields: Vec<_> = stored.iter().map(|m| m.fields.as_deref()).collect();
        assert_eq!(fields, [Some("{\"a\":1}"), None, None, None, None]);
    }

    #[tokio::test]
    async fn what_a_database_cannot_store_is_left_out() {
        let long = "x".repeat(MAX_UNIT + 1);
        let with = |unit: &str, value| MetricEvent {
            unit: unit.into(),
            value,
            ..metric("shop", "buy", 1)
        };
        let request = ReportEventsRequest {
            exposures: vec![
                exposure(&long, "on", 1),
                exposure("\0", "on", 1),
                exposure("u", "on", 1),
            ],
            metrics: vec![with(&long, 1.0), with("u", f64::NAN), with("\0", 1.0)],
            evaluations: vec![
                EvaluationCount { flag_key: long.clone(), ..evaluation("shop", 1) },
                EvaluationCount { variant: long.clone(), ..evaluation("shop", 1) },
            ],
            requests: ["a\0".into(), "x".repeat(MAX_PROJECT + 1)]
                .map(|project| RequestCount { project, count: 1 })
                .into(),
            ..Default::default()
        };
        let stored = Memory::default().send(1, request).await;
        assert_eq!((stored.exposures.len(), stored.exposures[0].unit.as_str()), (1, "u"));
        assert!(stored.metrics.is_empty() && stored.usage.is_empty());
    }
}
