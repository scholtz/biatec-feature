//! The only code that alters flags, segments and snapshots.
//!
//! A change is applied in a transaction, all environments are compiled, and
//! the result is published together with the change or not at all.

use std::collections::BTreeMap;

use crate::db::Json;
use crate::db::{self, Db, Executor, Tx};
use biatec_engine::MAX_EXPANDED_BYTES;
use biatec_proto::sync::{SdkKey, SdkKeyKind, SnapshotContent};
use biatec_proto::{MAX_MESSAGE_BYTES, SCHEMA_VERSION, sha256};
use prost::Message as _;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::compile::{
    self, Flag, RunningExperiment, Source, compile_sized, fits, matcher_logic, observable,
};
use crate::error::{Error, Result};
use crate::hub::CHANNEL;
use crate::limits::{self, Limit};
use crate::messages::{Message, Part};
use crate::model::{
    Change, FlagConfig, FlagType, FlagUpdate, Matcher, NewFlag, Segment, Serve, valid_flag_key,
    valid_key,
};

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

/// Serialises writers of one project across all replicas. Rows that refer to the
/// project, such as events of its experiments, can still be added meanwhile.
pub async fn lock_project(tx: &mut Tx, project: &str) -> Result<()> {
    db::query_scalar::<String>("select key from projects where key = $1 for no key update")
        .bind(project)
        .fetch_optional(tx)
        .await?
        .map(|_| ())
        .ok_or_else(|| Error::NotFound(Message::ProjectNotFound { project: project.into() }))
}

/// What is stored already, however large. It must be possible to change it, above
/// all to turn a flag off.
async fn load(tx: &mut Tx, project: &str) -> Result<Project> {
    load_from(tx, project, None, usize::MAX).await
}

/// `before` is how large it was: a project that is over the limit can still become
/// smaller.
async fn load_within_limits(tx: &mut Tx, project: &str, before: usize) -> Result<Project> {
    let max_expanded = match limits::is_limited(tx, project).await? {
        true => limits::EXPANDED_BYTES,
        false => MAX_EXPANDED_BYTES,
    };
    load_from(tx, project, None, max_expanded.max(before)).await
}

/// Without `environment`, all of them.
async fn load_from(
    tx: &mut Tx,
    project: &str,
    environment: Option<&str>,
    max_expanded: usize,
) -> Result<Project> {
    type Values = Json<BTreeMap<String, Value>>;
    type FlagRow = (String, String, Values, Values, bool);
    let flags: Vec<FlagRow> = db::query_as(
        "select key, type, variants, metadata, client_visible from flags
         where project = $1 and not archived order by key",
    )
    .bind(project)
    .fetch_all(&mut *tx)
    .await?;
    let configs: Vec<(String, String, Json<FlagConfig>)> = db::query_as(
        "select c.flag, c.environment, c.config
             from flag_configs c join flags f on f.project = c.project and f.key = c.flag
             where c.project = $1 and not f.archived and ($2::text is null or c.environment = $2)",
    )
    .bind(project)
    .bind(environment)
    .fetch_all(&mut *tx)
    .await?;
    let mut configs: BTreeMap<(String, String), FlagConfig> =
        configs.into_iter().map(|(flag, env, config)| ((env, flag), config.0)).collect();
    let segments: Vec<(String, Json<Matcher>)> =
        db::query_as("select key, rule from segments where project = $1")
            .bind(project)
            .fetch_all(&mut *tx)
            .await?;
    let segments: BTreeMap<_, _> = segments.into_iter().map(|(k, rule)| (k, rule.0)).collect();
    let experiments: Vec<(String, String, String, String)> = db::query_as(
        "select environment, id::text, key, flag from experiments
         where project = $1 and status = 'running' order by key",
    )
    .bind(project)
    .fetch_all(&mut *tx)
    .await?;
    let keys: Vec<(String, Vec<u8>, String)> = db::query_as(
        "select environment, hash, kind from sdk_keys where project = $1
             and not exists (select 1 from projects p join organizations o on o.key = p.organization
                 where p.key = $1 and o.blocked)
         order by hash",
    )
    .bind(project)
    .fetch_all(&mut *tx)
    .await?;
    let environments: Vec<(String, bool)> = db::query_as(
        "select e.key, e.protected and o.approvals
             from environments e, projects p join organizations o on o.key = p.organization
             where p.key = $1 and ($2::text is null or e.key = $2) order by e.position, e.key",
    )
    .bind(project)
    .bind(environment)
    .fetch_all(&mut *tx)
    .await?;

    let (mut out, mut expanded) = (Vec::new(), 0);
    for (key, protected) in environments {
        let mut compiled = Vec::new();
        for (flag, flag_type, variants, metadata, client_visible) in &flags {
            // An environment without configuration behaves as disabled.
            let config = configs.remove(&(key.clone(), flag.clone()));
            compiled.push(Flag {
                key: flag.clone(),
                flag_type: text(flag_type.clone())?,
                variants: variants.0.clone(),
                metadata: metadata.0.clone(),
                client_visible: *client_visible,
                config: config.unwrap_or_else(|| initial_config(&variants.0)),
            });
        }
        let source = Source {
            max_expanded,
            project: project.to_owned(),
            flags: compiled,
            segments: segments.clone(),
            experiments: experiments
                .iter()
                .filter(|(env, ..)| *env == key)
                .map(|(_, id, key, flag)| RunningExperiment {
                    id: id.clone(),
                    key: key.clone(),
                    flag: flag.clone(),
                })
                .collect(),
            sdk_keys: keys
                .iter()
                .filter(|(env, ..)| *env == key)
                .map(|(_, hash, kind)| SdkKey {
                    hash: hash.clone(),
                    kind: match kind.as_str() {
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
        out.push((Environment { key, protected }, content));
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

/// `limited` refuses snapshots that are too large for the free service.
async fn publish(tx: &mut Tx, project: &str, state: Project, limited: bool) -> Result<()> {
    let mut published = false;
    for (environment, content) in state.environments {
        let content = content.encode_to_vec();
        let checksum = sha256(&content);
        let last: Option<(i64, Vec<u8>, i32)> = db::query_as(
            "select revision, checksum, octet_length(content) from snapshots where project = $1 and environment = $2
             order by revision desc limit 1",
        )
        .bind(project)
        .bind(&environment.key)
        .fetch_optional(&mut *tx)
        .await?;
        let (revision, last_size) = match last {
            Some((_, current, _)) if current == checksum => continue,
            Some((revision, _, size)) => (revision + 1, size as usize),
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
        db::query(
            "insert into snapshots (project, environment, revision, schema_version, checksum, content)
             values ($1, $2, $3, $4, $5, $6)",
        )
        .bind(project)
        .bind(&environment.key)
        .bind(revision)
        .bind(SCHEMA_VERSION as i32)
        .bind(checksum)
        .bind(content)
        .execute(&mut *tx)
        .await?;
        db::query(
            "delete from snapshots where project = $1 and environment = $2 and revision <= $3",
        )
        .bind(project)
        .bind(&environment.key)
        .bind(revision - KEPT_SNAPSHOTS)
        .execute(&mut *tx)
        .await?;
        published = true;
    }
    if published {
        notify(tx).await?;
    }
    Ok(())
}

/// Announces new snapshots or keys. Delivered when the transaction commits.
pub async fn notify(tx: &mut Tx) -> Result<()> {
    Ok(tx.notify(CHANNEL).await?)
}

/// Compiles and publishes after changes that are not subject to approval,
/// such as new keys. Does nothing for environments without a difference.
pub async fn republish(tx: &mut Tx, project: &str) -> Result<()> {
    let state = load(tx, project).await?;
    publish(tx, project, state, false).await
}

/// Like `republish`, for changes that can make a snapshot much larger.
pub async fn republish_within_limits(tx: &mut Tx, project: &str) -> Result<()> {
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

pub async fn audit(tx: &mut Tx, entry: AuditEntry<'_>) -> Result<()> {
    let organization: String = db::query_scalar(
        "select coalesce($1, (select organization from projects where key = $2), 'default')",
    )
    .bind(entry.organization)
    .bind(entry.project)
    .fetch_one(&mut *tx)
    .await?;
    // Turning something off or taking it away has to work at any time. There
    // cannot be more of that than of what was added before. The changes of an
    // approved request have entries of their own.
    let verb = entry.action.rsplit('.').next().unwrap_or_default();
    let free = ["disable", "stop", "archive", "delete", "revoke", "approve", "reject"];
    let quota = match free.contains(&verb) {
        true => None,
        false => limits::quota(tx, &organization, entry.urgent).await?,
    };
    db::query(
        "insert into audit (actor, action, project, environment, target, before, after,
             organization, quota)
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(entry.actor)
    .bind(entry.action)
    .bind(entry.project)
    .bind(entry.environment)
    .bind(entry.target)
    .bind(entry.before)
    .bind(entry.after)
    .bind(organization)
    .bind(quota)
    .execute(tx)
    .await?;
    Ok(())
}

/// Whether the changes do nothing but turn flags off.
pub async fn turns_off(tx: &mut Tx, project: &str, changes: &[Change]) -> Result<bool> {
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
pub async fn any_is_on(tx: &mut Tx, project: &str, changes: &[Change]) -> Result<bool> {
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
    tx: &mut Tx,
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
    tx: &mut Tx,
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

async fn apply(tx: &mut Tx, actor: &str, project: &str, change: Change) -> Result<()> {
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
        Change::DeleteSegment { segment } => {
            let before = find_segment(tx, project, &segment).await?.ok_or_else(|| {
                Error::NotFound(Message::SegmentNotFound { segment: (&segment).into() })
            })?;
            db::query("delete from segments where project = $1 and key = $2")
                .bind(project)
                .bind(&segment)
                .execute(&mut *tx)
                .await?;
            let entry = AuditEntry {
                actor,
                action: "segment.delete",
                project: Some(project),
                target: &segment,
                before: Some(before),
                ..Default::default()
            };
            audit(tx, entry).await
        }
    }
}

pub async fn find_flag(on: impl Executor, project: &str, flag: &str) -> Result<Option<Value>> {
    let row = db::query_as(
        "select project, key, type, kind, description, owner, tags, variants, client_visible,
             archived, version, metadata, created_at, updated_at
         from flags where project = $1 and key = $2",
    );
    Ok(row.bind(project).bind(flag).fetch_optional(on).await?)
}

async fn find_segment(tx: &mut Tx, project: &str, segment: &str) -> Result<Option<Value>> {
    let row = db::query_as(
        "select project, key, name, description, rule, version, updated_at
         from segments where project = $1 and key = $2",
    );
    Ok(row.bind(project).bind(segment).fetch_optional(tx).await?)
}

async fn apply_config(
    tx: &mut Tx,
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
    let running: Option<String> = db::query_scalar(
        "select key from experiments
         where project = $1 and flag = $2 and environment = $3 and status = 'running'",
    )
    .bind(project)
    .bind(flag)
    .bind(environment)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(experiment) = running
        && (config.fallthrough != before.fallthrough || config.custom.is_some())
    {
        return Err(Error::Conflict(Message::ExperimentLocksSplit {
            experiment: experiment.into(),
        }));
    }
    db::query(
        "insert into flag_configs (project, flag, environment, config, version, updated_by)
         values ($1, $2, $3, $4, 1, $5)
         on conflict (project, flag, environment) do update
         set config = excluded.config, version = flag_configs.version + 1,
             updated_at = now(), updated_by = excluded.updated_by",
    )
    .bind(project)
    .bind(flag)
    .bind(environment)
    .bind(Json(&config))
    .bind(actor)
    .execute(&mut *tx)
    .await?;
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
    tx: &mut Tx,
    project: &str,
    flag: &str,
    environment: &str,
) -> Result<(FlagConfig, i64)> {
    let variants: Option<Json<BTreeMap<String, Value>>> =
        db::query_scalar("select variants from flags where project = $1 and key = $2")
            .bind(project)
            .bind(flag)
            .fetch_optional(&mut *tx)
            .await?;
    let variants =
        variants.ok_or_else(|| Error::NotFound(Message::FlagNotFound { flag: flag.into() }))?;
    let exists: Option<String> = db::query_scalar("select key from environments where key = $1")
        .bind(environment)
        .fetch_optional(&mut *tx)
        .await?;
    exists.ok_or_else(|| {
        Error::NotFound(Message::EnvironmentNotFound { environment: environment.into() })
    })?;
    let row: Option<(Json<FlagConfig>, i64)> = db::query_as(
        "select config, version from flag_configs
         where project = $1 and flag = $2 and environment = $3",
    )
    .bind(project)
    .bind(flag)
    .bind(environment)
    .fetch_optional(&mut *tx)
    .await?;
    Ok(row.map_or_else(|| (initial_config(&variants.0), 0), |(config, v)| (config.0, v)))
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

async fn apply_flag(
    tx: &mut Tx,
    actor: &str,
    project: &str,
    flag: &str,
    update: FlagUpdate,
    version: i64,
) -> Result<()> {
    let missing = || Error::NotFound(Message::FlagNotFound { flag: flag.into() });
    let before = find_flag(&mut *tx, project, flag).await?.ok_or_else(missing)?;
    check_version(version, before["version"].as_i64().unwrap_or_default())?;
    let flag_type: FlagType = serde_json::from_value(before["type"].clone())?;
    if let Some(variants) = &update.variants {
        compile::validate_variants(flag_type, variants).map_err(Error::Invalid)?;
    }
    if let Some(metadata) = &update.metadata {
        compile::validate_metadata(metadata).map_err(Error::Invalid)?;
    }
    if update.variants.is_some() || update.archived == Some(true) {
        let running: i64 = db::query_scalar(
            "select count(*) from experiments
             where project = $1 and flag = $2 and status = 'running'",
        )
        .bind(project)
        .bind(flag)
        .fetch_one(&mut *tx)
        .await?;
        if running > 0 {
            return Err(Error::Conflict(Message::ExperimentLocksFlag));
        }
    }
    db::query(
        "update flags set
             kind = coalesce($3, kind), description = coalesce($4, description),
             owner = coalesce($5, owner), tags = coalesce($6, tags),
             variants = coalesce($7, variants), client_visible = coalesce($8, client_visible),
             archived = coalesce($9, archived), metadata = coalesce($10, metadata),
             version = version + 1, updated_at = now()
         where project = $1 and key = $2",
    )
    .bind(project)
    .bind(flag)
    .bind(update.kind.map(name).transpose()?)
    .bind(update.description)
    .bind(update.owner)
    .bind(update.tags)
    .bind(update.variants.map(Json))
    .bind(update.client_visible)
    .bind(update.archived)
    .bind(update.metadata.map(Json))
    .execute(&mut *tx)
    .await?;
    let after = find_flag(&mut *tx, project, flag).await?.ok_or_else(missing)?;
    let entry = AuditEntry {
        actor,
        // Only a real change of the state: archiving does not count for the
        // limit of a day, so it must not cover other updates.
        action: match (before["archived"] == true, update.archived) {
            (false, Some(true)) => "flag.archive",
            (true, Some(false)) => "flag.restore",
            _ => "flag.update",
        },
        project: Some(project),
        target: flag,
        before: Some(before),
        after: Some(after),
        ..Default::default()
    };
    audit(tx, entry).await
}

async fn apply_segment(
    tx: &mut Tx,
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
    let before = find_segment(tx, project, &segment.key).await?;
    let current = before.as_ref().and_then(|row| row["version"].as_i64()).unwrap_or_default();
    check_version(version, current)?;
    db::query(
        "insert into segments (project, key, name, description, rule) values ($1, $2, $3, $4, $5)
         on conflict (project, key) do update
         set name = excluded.name, description = excluded.description, rule = excluded.rule,
             version = segments.version + 1, updated_at = now()",
    )
    .bind(project)
    .bind(&segment.key)
    .bind(&segment.name)
    .bind(&segment.description)
    .bind(Json(&segment.rule))
    .execute(&mut *tx)
    .await?;
    if before.is_none() {
        limits::in_project(tx, project, Limit::Segments).await?;
    }
    let entry = AuditEntry {
        actor,
        action: if before.is_some() { "segment.update" } else { "segment.create" },
        project: Some(project),
        target: &segment.key,
        before,
        after: Some(serde_json::to_value(&segment)?),
        ..Default::default()
    };
    audit(tx, entry).await
}

/// Creates a flag, optionally with configurations.
pub async fn create_flag(
    tx: &mut Tx,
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
    tx: &mut Tx,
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
    tx: &mut Tx,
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
    db::query(
        "insert into flags (project, key, type, kind, description, owner, tags, variants,
             client_visible, metadata)
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(project)
    .bind(&flag.key)
    .bind(name(flag.flag_type)?)
    .bind(name(flag.kind)?)
    .bind(&flag.description)
    .bind(&flag.owner)
    .bind(&flag.tags)
    .bind(Json(&flag.variants))
    .bind(flag.client_visible)
    .bind(Json(&flag.metadata))
    .execute(&mut *tx)
    .await
    .map_err(|error| match error {
        db::Error::Unique(_) => exists(),
        error => error.into(),
    })?;
    let created = find_flag(&mut *tx, project, &flag.key).await?;
    limits::in_project(tx, project, Limit::Flags).await?;
    let entry = AuditEntry {
        actor,
        action: "flag.create",
        project: Some(project),
        target: &flag.key,
        after: created,
        ..Default::default()
    };
    audit(tx, entry).await?;
    for (environment, config) in configs {
        apply_config(tx, actor, project, &flag.key, &environment, config, 0).await?;
    }
    Ok(())
}

/// Compiled content of one environment, including changes of this transaction.
pub async fn compiled(db: &Db, project: &str, environment: &str) -> Result<SnapshotContent> {
    let mut tx = db.begin().await?;
    let mut state = load_from(&mut tx, project, Some(environment), usize::MAX).await?;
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
