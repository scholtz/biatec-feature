//! The only code that alters flags, segments and snapshots.
//!
//! A change is applied in a transaction, all environments are compiled, and
//! the result is published together with the change or not at all.

use std::collections::BTreeMap;

use biatec_engine::MAX_EXPANDED_BYTES;
use biatec_proto::sync::{SdkKey, SdkKeyKind, SnapshotContent};
use biatec_proto::{MAX_MESSAGE_BYTES, SCHEMA_VERSION, sha256};
use prost::Message as _;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::auth::OPERATOR;
use crate::compile::{
    self, Flag, RunningExperiment, Source, compile_sized, fits, matcher_logic, observable,
};
use crate::db::{self, AuditLog, Database, FlagRecord, Flags, NewSnapshot, Transaction};
use crate::error::{Error, Result};
use crate::limits::{self, Limit};
use crate::messages::{Message, Part};
use crate::model::{
    Change, FlagConfig, FlagType, FlagUpdate, NewFlag, Segment, Serve, Weighted, valid_flag_key,
    valid_key,
};
use crate::webhooks;

const KEPT_SNAPSHOTS: i64 = 50;
/// The rest of a message is for the names around the content.
const MAX_SNAPSHOT_BYTES: usize = MAX_MESSAGE_BYTES - 64 * 1024;

/// Whether the caller may alter protected environments.
#[derive(Clone, Copy, PartialEq)]
pub enum Approval {
    Missing,
    /// Approved by a second person, or a kill switch.
    Given,
}

struct Environment {
    key: String,
    protected: bool,
}

struct Project {
    environments: Vec<(Environment, SnapshotContent)>,
    /// The largest size of an environment, see `Source::max_expanded`.
    expanded: usize,
}

fn text<T: DeserializeOwned>(value: String) -> Result<T> {
    Ok(serde_json::from_value(Value::String(value))?)
}

/// Text form of an enum, as stored in the database.
pub fn name(value: impl Serialize) -> Result<String> {
    Ok(serde_json::to_value(value)?.as_str().unwrap_or_default().to_owned())
}

/// Serialises writers of one project across all replicas.
pub async fn lock_project(tx: &mut dyn Transaction, project: &str) -> Result<()> {
    let missing = || Error::NotFound(Message::ProjectNotFound { project: project.into() });
    tx.lock_project(project).await?.then_some(()).ok_or_else(missing)
}

/// What is stored already, however large. It must be possible to change it, above
/// all to turn a flag off.
async fn load(tx: &mut dyn Transaction, project: &str) -> Result<Project> {
    load_from(tx, project, None, usize::MAX).await
}

/// `before` is how large it was: a project that is over the limit can still become
/// smaller.
async fn load_within_limits(
    tx: &mut dyn Transaction,
    project: &str,
    before: usize,
) -> Result<Project> {
    let max_expanded = match limits::is_limited(tx, project).await? {
        true => limits::EXPANDED_BYTES,
        false => MAX_EXPANDED_BYTES,
    };
    load_from(tx, project, None, max_expanded.max(before)).await
}

/// Without `environment`, all of them.
async fn load_from(
    tx: &mut dyn Transaction,
    project: &str,
    environment: Option<&str>,
    max_expanded: usize,
) -> Result<Project> {
    let flags = tx.active_flags(project).await?;
    let configs = tx.active_configs(project, environment).await?;
    let mut configs: BTreeMap<(String, String), FlagConfig> =
        configs.into_iter().map(|c| ((c.environment, c.flag), c.config)).collect();
    let segments = tx.segment_rules(project).await?;
    let experiments = tx.experiments_in(project).await?;
    let keys = tx.active_keys(project).await?;
    let over_free_until = tx.stopped_until(project).await?;
    let environments = tx.environments_of(project, environment).await?;

    let (mut out, mut expanded) = (Vec::new(), 0);
    for db::ProjectEnvironment { key, needs_approval } in environments {
        let mut compiled = Vec::new();
        for flag in &flags {
            // An environment without configuration behaves as disabled.
            let config = configs.remove(&(key.clone(), flag.key.clone()));
            compiled.push(Flag {
                key: flag.key.clone(),
                flag_type: text(flag.flag_type.clone())?,
                variants: flag.variants.clone(),
                metadata: flag.metadata.clone(),
                client_visible: flag.client_visible,
                config: config.unwrap_or_else(|| initial_config(&flag.variants)),
            });
        }
        let source = Source {
            over_free_until,
            max_expanded,
            project: project.to_owned(),
            flags: compiled,
            segments: segments.clone(),
            // A draft collects metrics, so that the result has data from before the start.
            collect_metrics: experiments.iter().any(|e| e.environment == key),
            experiments: experiments
                .iter()
                .filter(|running| running.environment == key && running.status == "running")
                .map(|running| RunningExperiment {
                    id: running.id.to_string(),
                    key: running.key.clone(),
                    flag: running.flag.clone(),
                })
                .collect(),
            sdk_keys: keys
                .iter()
                .filter(|sdk_key| sdk_key.environment == key)
                .map(|sdk_key| SdkKey {
                    hash: sdk_key.hash.clone(),
                    kind: match sdk_key.kind.as_str() {
                        "server" => SdkKeyKind::Server,
                        _ => SdkKeyKind::Client,
                    }
                    .into(),
                })
                .collect(),
        };
        let (content, size) = compile_sized(&source).map_err(|problem| {
            let environment = Part::from(&key);
            Error::Invalid(Message::InEnvironment { environment, problem: problem.into() })
        })?;
        expanded = expanded.max(size);
        out.push((Environment { key, protected: needs_approval }, content));
    }
    Ok(Project { environments: out, expanded })
}

/// New flags are off and leave the decision to the application.
fn initial_config(variants: &BTreeMap<String, Value>) -> FlagConfig {
    let first = match variants.contains_key("on") {
        true => Some("on".to_owned()),
        false => variants.keys().next().cloned(),
    };
    FlagConfig {
        enabled: false,
        off_variant: None,
        rules: vec![],
        fallthrough: Serve::Variant { variant: first },
        custom: None,
    }
}

/// `limited` refuses snapshots that are too large for the hosted service.
async fn publish(
    tx: &mut dyn Transaction,
    project: &str,
    state: Project,
    limited: bool,
) -> Result<()> {
    let mut published = false;
    for (environment, content) in state.environments {
        let content = content.encode_to_vec();
        let checksum = sha256(&content);
        let last = tx.last_snapshot(project, &environment.key).await?;
        let (revision, last_size) = match last {
            Some(last) if last.checksum == checksum => continue,
            Some(last) => (last.revision + 1, last.size as usize),
            None => (1, 0),
        };
        let too_large = |limit: usize| {
            Error::Invalid(Message::DefinitionTooLarge {
                size: content.len().to_string().into(),
                limit: limit.to_string().into(),
            })
        };
        // An edge could not receive it, nor anything that comes after it.
        if content.len() > MAX_SNAPSHOT_BYTES {
            return Err(too_large(MAX_SNAPSHOT_BYTES));
        }
        // A project that is over the limit can still become smaller.
        if limited && content.len() > limits::SNAPSHOT_BYTES && content.len() > last_size {
            return Err(too_large(limits::SNAPSHOT_BYTES));
        }
        let snapshot = NewSnapshot {
            project,
            environment: &environment.key,
            revision,
            schema_version: SCHEMA_VERSION as i32,
            checksum: &checksum,
            content: &content,
        };
        tx.insert_snapshot(&snapshot).await?;
        tx.delete_snapshots(project, &environment.key, revision - KEPT_SNAPSHOTS).await?;
        published = true;
    }
    if published {
        tx.announce().await?;
    }
    Ok(())
}

/// Compiles and publishes after changes that are not subject to approval,
/// such as new keys. Does nothing for environments without a difference.
pub async fn republish(tx: &mut dyn Transaction, project: &str) -> Result<()> {
    let state = load(tx, project).await?;
    publish(tx, project, state, false).await
}

/// Like `republish`, for changes that can make a snapshot much larger.
pub async fn republish_within_limits(tx: &mut dyn Transaction, project: &str) -> Result<()> {
    let state = load_within_limits(tx, project, 0).await?;
    let limited = limits::is_limited(tx, project).await?;
    publish(tx, project, state, limited).await
}

#[derive(Default)]
pub struct AuditEntry<'a> {
    /// Needed only without an existing project, which knows its organization.
    pub organization: Option<&'a str>,
    pub actor: &'a str,
    pub action: &'a str,
    pub project: Option<&'a str>,
    pub environment: Option<&'a str>,
    pub target: &'a str,
    pub before: Option<Value>,
    pub after: Option<Value>,
    /// Only turns something off, so it has to work also at the limit of a day.
    pub urgent: bool,
}

pub async fn audit(tx: &mut dyn AuditLog, entry: AuditEntry<'_>) -> Result<()> {
    let organization = match (entry.organization, entry.project) {
        (Some(organization), _) => Some(organization.to_owned()),
        (None, Some(project)) => tx.owner_of(project).await?,
        (None, None) => None,
    };
    let organization = organization.unwrap_or_else(|| OPERATOR.into());
    // Turning something off or taking it away has to work at any time. There
    // cannot be more of that than of what was added before. The changes of an
    // approved request have entries of their own.
    let verb = entry.action.rsplit('.').next().unwrap_or_default();
    // What a schedule does has entries of its own, and must be settled whatever the limit.
    let free = [
        "disable", "stop", "archive", "delete", "revoke", "approve", "reject", "apply", "fail",
        "cancel", "delay", "pause", "rollback",
    ];
    let quota = match free.contains(&verb) {
        true => None,
        false => limits::quota(tx, &organization, entry.urgent).await?,
    };
    webhooks::tell(tx, &organization, &entry).await?;
    Ok(tx.append(&organization, entry, quota).await?)
}

/// Whether the changes do nothing but turn flags off.
pub async fn turns_off(
    tx: &mut dyn Transaction,
    project: &str,
    changes: &[Change],
) -> Result<bool> {
    for change in changes {
        let Change::FlagConfig { flag, environment, config, .. } = change else {
            return Ok(false);
        };
        let (mut current, _) = current_config(tx, project, flag, environment).await?;
        current.enabled = false;
        if current != *config {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether one of the flags is on now. Turning off what is off is not urgent.
pub async fn any_is_on(
    tx: &mut dyn Transaction,
    project: &str,
    changes: &[Change],
) -> Result<bool> {
    for change in changes {
        if let Change::FlagConfig { flag, environment, .. } = change
            && current_config(tx, project, flag, environment).await?.0.enabled
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Applies changes, checks protection and publishes, all in one transaction.
pub async fn execute(
    tx: &mut dyn Transaction,
    actor: &str,
    project: &str,
    changes: Vec<Change>,
    approval: Approval,
) -> Result<()> {
    lock_project(tx, project).await?;
    let before = load(tx, project).await?;
    // Never refused because of the size, although it can add a few bytes.
    let removes = changes.iter().all(|change| match change {
        Change::Flag { update, .. } => update.archived == Some(true),
        change => matches!(change, Change::DeleteSegment { .. }),
    });
    let within_limits = !removes && !turns_off(tx, project, &changes).await?;
    for change in changes {
        apply(tx, actor, project, change).await?;
    }
    finish(tx, project, before, approval, within_limits).await
}

/// Creates and configures flags for a source that applies a whole file, compiling and
/// publishing once. Protected environments stay as they are.
pub async fn apply_file(
    tx: &mut dyn Transaction,
    actor: &str,
    project: &str,
    created: Vec<(NewFlag, Vec<(String, FlagConfig)>)>,
    changes: Vec<Change>,
) -> Result<()> {
    lock_project(tx, project).await?;
    let before = load(tx, project).await?;
    // Turning off has to work whatever the size.
    let within_limits = !created.is_empty() || !turns_off(tx, project, &changes).await?;
    for (flag, configs) in created {
        insert_flag(tx, actor, project, flag, configs).await?;
    }
    for change in changes {
        apply(tx, actor, project, change).await?;
    }
    finish(tx, project, before, Approval::Missing, within_limits).await
}

/// Environments do not wait for projects: one can be added, moved or protected
/// between the two states.
fn changes_protected(before: &Project, after: &Project) -> bool {
    after.environments.iter().any(|(environment, new)| {
        let old = before.environments.iter().find(|(old, _)| old.key == environment.key);
        let protected = environment.protected || old.is_some_and(|(old, _)| old.protected);
        protected && old.is_none_or(|(_, old)| observable(old) != observable(new))
    })
}

async fn finish(
    tx: &mut dyn Transaction,
    project: &str,
    before: Project,
    approval: Approval,
    within_limits: bool,
) -> Result<()> {
    let after = match within_limits {
        true => load_within_limits(tx, project, before.expanded).await?,
        false => load(tx, project).await?,
    };
    let limited = within_limits && limits::is_limited(tx, project).await?;
    // Comparing results instead of listing sensitive operations also covers
    // indirect effects, such as a segment that is used by a flag.
    if approval == Approval::Missing && changes_protected(&before, &after) {
        return Err(Error::ApprovalRequired);
    }
    publish(tx, project, after, limited).await
}

async fn apply(tx: &mut dyn Transaction, actor: &str, project: &str, change: Change) -> Result<()> {
    match change {
        Change::FlagConfig { flag, environment, config, version } => {
            apply_config(tx, actor, project, &flag, &environment, config, version).await
        }
        Change::Flag { flag, update, version } => {
            apply_flag(tx, actor, project, &flag, update, version).await
        }
        Change::Segment { segment, version } => {
            apply_segment(tx, actor, project, segment, version).await
        }
        Change::Rollout { flag, environment, from, to, previous, percent }
        | Change::GuardedRollout { flag, environment, from, to, previous, percent, .. } => {
            let step = Step { flag: &flag, environment: &environment, from: &from, to: &to };
            apply_rollout(tx, actor, project, step, previous, percent).await
        }
        Change::DeleteSegment { segment } => {
            let before = tx.segment(project, &segment).await?.ok_or_else(|| {
                Error::NotFound(Message::SegmentNotFound { segment: (&segment).into() })
            })?;
            tx.delete_segment(project, &segment).await?;
            let entry = AuditEntry {
                actor,
                action: "segment.delete",
                project: Some(project),
                target: &segment,
                before: Some(serde_json::to_value(before)?),
                ..Default::default()
            };
            audit(tx, entry).await
        }
    }
}

struct Step<'a> {
    flag: &'a str,
    environment: &'a str,
    from: &'a str,
    to: &'a str,
}

/// How much of `to` the fallthrough serves, in thousandths of a percent. `None` when it is
/// something else than these two variants.
pub(crate) fn share_of(serve: &Serve, from: &str, to: &str) -> Option<u32> {
    match serve {
        Serve::Variant { variant: Some(variant) } if variant == from => Some(0),
        Serve::Variant { variant: Some(variant) } if variant == to => Some(100_000),
        Serve::Split { split, .. }
            if split.iter().all(|w| w.variant == from || w.variant == to) =>
        {
            Some(split.iter().filter(|w| w.variant == to).map(|w| w.weight).sum())
        }
        _ => None,
    }
}

/// `to` comes first, so that raising its share only moves units in one direction.
fn serve_share(step: &Step<'_>, percent: u32, bucket_by: Option<String>) -> Serve {
    let weighted = |variant: &str, weight| Weighted { variant: variant.to_owned(), weight };
    match percent {
        0 => Serve::Variant { variant: Some(step.from.to_owned()) },
        100_000.. => Serve::Variant { variant: Some(step.to.to_owned()) },
        percent => Serve::Split {
            split: vec![weighted(step.to, percent), weighted(step.from, 100_000 - percent)],
            bucket_by,
        },
    }
}

async fn apply_rollout(
    tx: &mut dyn Transaction,
    actor: &str,
    project: &str,
    step: Step<'_>,
    previous: u32,
    percent: u32,
) -> Result<()> {
    // Steps from the rollout endpoint are right. This is also reached by changes that were sent directly.
    if step.from == step.to || percent > 100_000 || previous >= percent {
        return Err(Error::Invalid(Message::RolloutPercent));
    }
    let (before, version) = current_config(tx, project, step.flag, step.environment).await?;
    // Somebody changed it by hand, or an earlier step did not run: the rollout stops.
    if share_of(&before.fallthrough, step.from, step.to) != Some(previous) {
        return Err(Error::Conflict(Message::RolloutChanged { flag: step.flag.into() }));
    }
    let bucket_by = match &before.fallthrough {
        Serve::Split { bucket_by, .. } => bucket_by.clone(),
        Serve::Variant { .. } => None,
    };
    let fallthrough = serve_share(&step, percent, bucket_by);
    let config = FlagConfig { fallthrough, ..before };
    apply_config(tx, actor, project, step.flag, step.environment, config, version).await
}

async fn apply_config(
    tx: &mut dyn Transaction,
    actor: &str,
    project: &str,
    flag: &str,
    environment: &str,
    config: FlagConfig,
    version: i64,
) -> Result<()> {
    let (before, current) = current_config(tx, project, flag, environment).await?;
    check_version(version, current)?;
    // Nothing to do, and nothing that a limit could refuse.
    let same = config == before;
    if same && current > 0 {
        return Ok(());
    }
    let size = serde_json::to_string(&config)?.len();
    // One can always turn a flag off.
    let off = config == FlagConfig { enabled: false, ..before.clone() };
    if size > limits::CONFIG_BYTES && !off && limits::is_limited(tx, project).await? {
        return Err(Error::Invalid(Message::DefinitionTooLarge {
            size: size.to_string().into(),
            limit: limits::CONFIG_BYTES.to_string().into(),
        }));
    }
    let running = tx.running_with(project, flag, Some(environment)).await?;
    if let Some(experiment) = running
        && (config.fallthrough != before.fallthrough || config.custom.is_some())
    {
        return Err(Error::Conflict(Message::ExperimentLocksSplit {
            experiment: experiment.into(),
        }));
    }
    tx.save_config(project, flag, environment, &config, actor).await?;
    // It was only the default, which follows the variants, and is stored now.
    if same {
        return Ok(());
    }
    let entry = AuditEntry {
        organization: None,
        actor,
        action: match (before.enabled, config.enabled) {
            (false, true) => "flag.enable",
            (true, false) => "flag.disable",
            _ => "flag.configure",
        },
        project: Some(project),
        environment: Some(environment),
        target: flag,
        before: Some(serde_json::to_value(&before)?),
        after: Some(serde_json::to_value(&config)?),
        urgent: false,
    };
    audit(tx, entry).await
}

/// Configuration and version of a flag, version 0 when it was never set.
pub async fn current_config(
    tx: &mut dyn Transaction,
    project: &str,
    flag: &str,
    environment: &str,
) -> Result<(FlagConfig, i64)> {
    let variants = tx.variants(project, flag).await?;
    let variants =
        variants.ok_or_else(|| Error::NotFound(Message::FlagNotFound { flag: flag.into() }))?;
    if !tx.environment_keys().await?.iter().any(|key| key == environment) {
        return Err(Error::NotFound(Message::EnvironmentNotFound {
            environment: environment.into(),
        }));
    }
    let stored = tx.config(project, flag, environment).await?;
    Ok(stored.map_or_else(|| (initial_config(&variants), 0), |s| (s.config, s.version)))
}

fn check_version(expected: i64, current: i64) -> Result<()> {
    if expected == current {
        return Ok(());
    }
    Err(Error::Conflict(Message::ChangedMeanwhile {
        current: current.to_string().into(),
        expected: expected.to_string().into(),
    }))
}

/// The flag, or an answer that tells which one is missing.
pub async fn find_flag(tx: &mut dyn Flags, project: &str, flag: &str) -> Result<FlagRecord> {
    let missing = || Error::NotFound(Message::FlagNotFound { flag: flag.into() });
    tx.flag(project, flag).await?.ok_or_else(missing)
}

async fn apply_flag(
    tx: &mut dyn Transaction,
    actor: &str,
    project: &str,
    flag: &str,
    update: FlagUpdate,
    version: i64,
) -> Result<()> {
    let before = find_flag(tx, project, flag).await?;
    check_version(version, before.version)?;
    let flag_type: FlagType = text(before.flag_type.clone())?;
    if let Some(variants) = &update.variants {
        compile::validate_variants(flag_type, variants).map_err(Error::Invalid)?;
    }
    if let Some(metadata) = &update.metadata {
        compile::validate_metadata(metadata).map_err(Error::Invalid)?;
    }
    if (update.variants.is_some() || update.archived == Some(true))
        && tx.running_with(project, flag, None).await?.is_some()
    {
        return Err(Error::Conflict(Message::ExperimentLocksFlag));
    }
    tx.update_flag(project, flag, &update).await?;
    let after = find_flag(tx, project, flag).await?;
    let entry = AuditEntry {
        actor,
        // Only a real change of the state: archiving does not count for the
        // limit of a day, so it must not cover other updates.
        action: match (before.archived, update.archived) {
            (false, Some(true)) => "flag.archive",
            (true, Some(false)) => "flag.restore",
            _ => "flag.update",
        },
        project: Some(project),
        target: flag,
        before: Some(serde_json::to_value(before)?),
        after: Some(serde_json::to_value(after)?),
        ..Default::default()
    };
    audit(tx, entry).await
}

async fn apply_segment(
    tx: &mut dyn Transaction,
    actor: &str,
    project: &str,
    segment: Segment,
    version: i64,
) -> Result<()> {
    if !valid_key(&segment.key) {
        return Err(Error::Invalid(Message::InvalidSegmentKey));
    }
    fits([&segment.rule]).map_err(Error::Invalid)?;
    matcher_logic(&segment.rule, None).map_err(Error::Invalid)?;
    let before = tx.segment(project, &segment.key).await?;
    let current = before.as_ref().map_or(0, |segment| segment.version);
    check_version(version, current)?;
    tx.save_segment(project, &segment).await?;
    if before.is_none() {
        limits::in_project(tx, project, Limit::Segments).await?;
    }
    let entry = AuditEntry {
        actor,
        action: if before.is_some() { "segment.update" } else { "segment.create" },
        project: Some(project),
        target: &segment.key,
        before: before.map(serde_json::to_value).transpose()?,
        after: Some(serde_json::to_value(&segment)?),
        ..Default::default()
    };
    audit(tx, entry).await
}

/// Creates a flag, optionally with configurations.
pub async fn create_flag(
    tx: &mut dyn Transaction,
    actor: &str,
    project: &str,
    flag: NewFlag,
    configs: Vec<(String, FlagConfig)>,
    approval: Approval,
) -> Result<()> {
    create_flags(tx, actor, project, vec![(flag, configs)], approval).await
}

/// Compiles the project once for all flags.
pub async fn create_flags(
    tx: &mut dyn Transaction,
    actor: &str,
    project: &str,
    flags: Vec<(NewFlag, Vec<(String, FlagConfig)>)>,
    approval: Approval,
) -> Result<()> {
    lock_project(tx, project).await?;
    let before = load(tx, project).await?;
    for (flag, configs) in flags {
        insert_flag(tx, actor, project, flag, configs).await?;
    }
    finish(tx, project, before, approval, true).await
}

async fn insert_flag(
    tx: &mut dyn Transaction,
    actor: &str,
    project: &str,
    mut flag: NewFlag,
    configs: Vec<(String, FlagConfig)>,
) -> Result<()> {
    if !valid_flag_key(&flag.key) {
        return Err(Error::Invalid(Message::InvalidFlagKey));
    }
    if flag.variants.is_empty() && flag.flag_type == FlagType::Boolean {
        flag.variants = [("on".into(), json!(true)), ("off".into(), json!(false))].into();
    }
    compile::validate_variants(flag.flag_type, &flag.variants).map_err(Error::Invalid)?;
    compile::validate_metadata(&flag.metadata).map_err(Error::Invalid)?;
    let exists = || Error::Conflict(Message::FlagExists { flag: (&flag.key).into() });
    tx.insert_flag(project, &flag).await.map_err(|error| match error {
        db::Error::Unique(_) => exists(),
        error => error.into(),
    })?;
    let created = find_flag(tx, project, &flag.key).await?;
    limits::in_project(tx, project, Limit::Flags).await?;
    let entry = AuditEntry {
        actor,
        action: "flag.create",
        project: Some(project),
        target: &flag.key,
        after: Some(serde_json::to_value(created)?),
        ..Default::default()
    };
    audit(tx, entry).await?;
    for (environment, config) in configs {
        apply_config(tx, actor, project, &flag.key, &environment, config, 0).await?;
    }
    Ok(())
}

/// Compiled content of one environment, including changes of this transaction.
pub async fn compiled(
    database: &dyn Database,
    project: &str,
    environment: &str,
) -> Result<SnapshotContent> {
    let mut tx = database.begin().await?;
    let mut state = load_from(&mut *tx, project, Some(environment), usize::MAX).await?;
    state.environments.pop().map(|(_, content)| content).ok_or_else(|| {
        Error::NotFound(Message::EnvironmentNotFound { environment: environment.into() })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_environment_does_not_hide_a_change_of_production() {
        let project = |environments: &[(&str, bool, bool)]| Project {
            environments: environments
                .iter()
                .map(|(key, protected, on)| {
                    let state = if *on { "on" } else { "off" };
                    let flags =
                        json!({"flags": {"f": {"state": "ENABLED", "defaultVariant": state}}});
                    let environment = Environment { key: (*key).into(), protected: *protected };
                    let flag_configuration = flags.to_string();
                    (environment, SnapshotContent { flag_configuration, ..Default::default() })
                })
                .collect(),
            expanded: 0,
        };
        let before = project(&[("staging", false, true), ("production", true, true)]);
        let after = |production| {
            project(&[
                ("qa", false, true),
                ("staging", false, true),
                ("production", true, production),
            ])
        };
        assert!(changes_protected(&before, &after(false)));
        assert!(!changes_protected(&before, &after(true)));
        // Protected only before, only after, or new.
        let open = project(&[("staging", false, true), ("production", false, false)]);
        assert!(changes_protected(&before, &open) && changes_protected(&open, &before));
        assert!(changes_protected(&project(&[]), &before));
    }
}
