//! Environments that follow a flag file at an https address, such as one in a Git repository.
//!
//! The file is read about every minute and applied only when it has changed, so that what
//! somebody changes by hand, such as a kill switch, stays until the next change of the file.
//! It is applied as a change of the person who set the source up, and only while they still
//! have the right to make it. The address can belong to anybody, so nothing of an answer is
//! repeated, apart from the keys of flags, which have a limited form.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use biatec_engine::MAX_EXPANDED_BYTES;
use biatec_proto::clock::Clock;
use biatec_proto::sha256;
use reqwest::header::ACCEPT;
use reqwest::{Client, StatusCode, Url, redirect};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::Semaphore;
use tokio::task::{Id, JoinSet};
use tracing::{info, warn};
use uuid::Uuid;

use crate::api::{FlagdFlag, read_flagd, shared_metadata};
use crate::auth::{self, OPERATOR, Permission, Principal};
use crate::change::{AuditEntry, apply_file, audit, current_config, lock_project};
use crate::compile::{self, Flag, Source};
use crate::db::{Database, GitSourceApplied, GitSourceRecord, Transaction};
use crate::error::{Error, Result};
use crate::limits::{self, Limit};
use crate::messages::Message;
use crate::model::{Change, FlagConfig, FlagKind, FlagType, NewFlag, valid_flag_key};
use crate::webhooks::{Public, Targets};

/// The largest file.
pub const SIZE: usize = 1024 * 1024;
/// Seconds between two looks at a file.
const EVERY: i64 = 60;
/// Seconds until a file is tried again that could not be applied.
const AGAIN: i64 = 300;
/// How long one replica keeps the right to read one source.
pub(crate) const LEASE: i64 = 180;
/// How often to look for sources that are due.
const IDLE: Duration = Duration::from_secs(5);
/// Files that a replica reads at the same moment.
const PLACES: usize = 32;
/// Those of one organization, so that its slow servers do not hold up the others.
const PLACES_OF_ONE: usize = 4;
/// Files that are applied at the same time, so that the database stays free for others.
static APPLIES: Semaphore = Semaphore::const_new(2);
/// For the whole attempt.
const TIME: Duration = Duration::from_secs(15);
const TIME_TO_CONNECT: Duration = Duration::from_secs(5);
/// Accepted by GitHub and GitLab for the content of a file as it is.
const ACCEPTED: &str = "application/vnd.github.raw+json, application/json, */*";

/// Why a file could not be read. It says nothing about the network of the control plane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unread {
    Address,
    Connection,
    Timeout,
    Status(u16),
    TooLarge,
}

impl Unread {
    fn code(self) -> String {
        match self {
            Self::Address => "address".into(),
            Self::Connection => "connection".into(),
            Self::Timeout => "timeout".into(),
            Self::Status(status) => format!("status_{status}"),
            Self::TooLarge => "too_large".into(),
        }
    }
}

/// Reads the file at an address.
#[async_trait]
pub trait Files: Send + Sync {
    /// At most `SIZE` bytes, with the token unless it is empty.
    async fn get(
        &self,
        organization: &str,
        url: &str,
        token: &str,
    ) -> std::result::Result<Vec<u8>, Unread>;
}

/// Reads over HTTP, with the same limits on addresses as webhooks.
pub struct Http {
    pub targets: Targets,
}

#[async_trait]
impl Files for Http {
    async fn get(
        &self,
        organization: &str,
        url: &str,
        token: &str,
    ) -> std::result::Result<Vec<u8>, Unread> {
        fetch(self.targets, organization, url, token).await
    }
}

/// The first one reaches only public addresses. Neither follows redirects, which could lead
/// anywhere, with the token.
fn clients() -> Option<&'static (Client, Client)> {
    static CLIENTS: OnceLock<Option<(Client, Client)>> = OnceLock::new();
    let build = || {
        let client = || {
            Client::builder()
                // GitHub refuses requests without one.
                .user_agent("Biatec-Feature")
                .redirect(redirect::Policy::none())
                .connect_timeout(TIME_TO_CONNECT)
                .timeout(TIME)
                .pool_max_idle_per_host(0)
        };
        // A proxy would resolve the names itself.
        let public = client().no_proxy().dns_resolver(Arc::new(Public)).build().ok()?;
        Some((public, client().build().ok()?))
    };
    CLIENTS.get_or_init(build).as_ref()
}

fn failure(error: &reqwest::Error) -> Unread {
    let mut causes = std::iter::successors(std::error::Error::source(error), |c| (*c).source());
    if causes.any(|cause| cause.is::<crate::webhooks::NotPublic>()) {
        Unread::Address
    } else if error.is_timeout() {
        Unread::Timeout
    } else {
        Unread::Connection
    }
}

async fn fetch(
    targets: Targets,
    organization: &str,
    url: &str,
    token: &str,
) -> std::result::Result<Vec<u8>, Unread> {
    // Checked again, as the settings of the installation may have changed. And a number as the
    // host does not go through the resolver.
    let url = targets.check(organization, url).ok_or(Unread::Address)?;
    let (public, private) = clients().ok_or(Unread::Connection)?;
    let client = if targets.allows_private(organization) { private } else { public };
    let mut request = client.get(url).header(ACCEPT, ACCEPTED);
    if !token.is_empty() {
        request = request.bearer_auth(token);
    }
    let mut answer = request.send().await.map_err(|error| failure(&error))?;
    if answer.status() != StatusCode::OK {
        return Err(Unread::Status(answer.status().as_u16()));
    }
    let mut file = Vec::new();
    while let Some(chunk) = answer.chunk().await.map_err(|error| failure(&error))? {
        if file.len() + chunk.len() > SIZE {
            return Err(Unread::TooLarge);
        }
        file.extend_from_slice(&chunk);
    }
    Ok(file)
}

/// The address without its query, which may hold a secret, for the audit log.
pub fn without_query(url: &str) -> String {
    Url::parse(url).map_or_else(
        |_| String::new(),
        |mut url| {
            url.set_query(None);
            url.set_fragment(None);
            url.into()
        },
    )
}

/// Why one flag did not follow the file.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct FlagProblem {
    /// Empty when the key itself is what is wrong.
    pub flag: String,
    /// `key`, `invalid`, `variants`, `archived`, `experiment`, `too_large` or `create_right`.
    pub code: String,
}

/// Most problems of single flags that are kept.
const PROBLEMS: usize = 50;

/// What the file asks to change.
#[derive(Default)]
struct Plan {
    created: Vec<(NewFlag, Vec<(String, FlagConfig)>)>,
    changes: Vec<Change>,
    managed: BTreeSet<String>,
    problems: BTreeSet<FlagProblem>,
}

/// Numbers are the same however they are written, as a database may rewrite them.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => a == b || a.as_f64() == b.as_f64(),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len() && a.iter().all(|(k, a)| b.get(k).is_some_and(|b| same(a, b)))
        }
        (a, b) => a == b,
    }
}

/// Whether a snapshot can have the flag like this.
fn compiles(key: &str, read: &FlagdFlag) -> bool {
    let source = Source {
        project: "check".into(),
        flags: vec![Flag {
            key: key.into(),
            flag_type: read.flag_type,
            variants: read.variants.clone(),
            metadata: read.metadata.clone(),
            client_visible: false,
            config: read.config.clone(),
        }],
        segments: BTreeMap::new(),
        experiments: vec![],
        collect_metrics: false,
        over_free_until: 0,
        sdk_keys: vec![],
        max_expanded: MAX_EXPANDED_BYTES,
    };
    compile::validate_variants(read.flag_type, &read.variants).is_ok()
        && compile::compile(&source).is_ok()
}

/// The parts of a flagd definition.
struct Definition {
    flags: Map<String, Value>,
    evaluators: Map<String, Value>,
    document: Value,
}

fn definition(file: &[u8]) -> Option<Definition> {
    let document: Value = serde_json::from_slice(file).ok()?;
    let flags = document.get("flags")?.as_object()?.clone();
    let evaluators = match document.get("$evaluators") {
        Some(evaluators) => evaluators.as_object()?.clone(),
        None => Map::new(),
    };
    Some(Definition { flags, evaluators, document })
}

/// Why nothing of a file is applied.
type Refused = &'static str;

async fn plan(
    tx: &mut dyn Transaction,
    source: &GitSourceRecord,
    author: &Principal,
    definition: &Definition,
    with_metadata: bool,
) -> Result<std::result::Result<Plan, Refused>> {
    let (project, environment) = (source.project.as_str(), source.environment.as_str());
    let limited = limits::is_limited(tx, project).await?;
    if limited && definition.flags.len() as i64 > Limit::Flags.max() {
        return Ok(Err("limit"));
    }
    let may_create = author.require_permission(Permission::FlagsWrite, Some(project), None).is_ok();
    let before: BTreeSet<String> = serde_json::from_str(&source.managed)?;
    let mut budget = if limited { limits::EXPANDED_BYTES } else { MAX_EXPANDED_BYTES };
    let (shared, _) = shared_metadata(&definition.document, with_metadata);
    let mut plan = Plan::default();
    for (key, flag) in &definition.flags {
        let mut problem = |flag: &str, code: &str| {
            plan.problems.insert(FlagProblem { flag: flag.into(), code: code.into() });
        };
        if !valid_flag_key(key) {
            problem("", "key");
            continue;
        }
        // Also when it does not follow the file now: it is still one of the file.
        if before.contains(key) {
            plan.managed.insert(key.clone());
        }
        // A spelling mistake must not switch a flag off.
        let state = matches!(flag["state"].as_str(), Some("ENABLED" | "DISABLED"));
        let default =
            matches!(flag.get("defaultVariant"), None | Some(Value::Null | Value::String(_)));
        let read =
            match read_flagd(flag, &definition.evaluators, &mut budget, &shared, with_metadata) {
                Ok(read) if state && default && compiles(key, &read) => read,
                // Past the budget of the references, the rest cannot be read: nothing is applied.
                Err(error) if error.is_too_large() || matches!(error, Message::RuleTooLarge) => {
                    return Ok(Err("too_large"));
                }
                _ => {
                    problem(key, "invalid");
                    continue;
                }
            };
        let size = serde_json::to_string(&read.config)?.len();
        if limited && size > limits::CONFIG_BYTES {
            problem(key, "too_large");
            continue;
        }
        let Some(existing) = tx.flag(project, key).await? else {
            if !may_create {
                problem(key, "create_right");
                continue;
            }
            if limited && serde_json::to_string(&read.variants)?.len() > limits::BODY_BYTES {
                problem(key, "too_large");
                continue;
            }
            let new = NewFlag {
                key: key.clone(),
                flag_type: read.flag_type,
                kind: FlagKind::Release,
                description: "From Git".into(),
                owner: String::new(),
                tags: vec![],
                variants: read.variants,
                metadata: read.metadata,
                client_visible: false,
            };
            plan.created.push((new, vec![(environment.to_owned(), read.config)]));
            plan.managed.insert(key.clone());
            continue;
        };
        if existing.archived {
            problem(key, "archived");
            continue;
        }
        let flag_type: FlagType =
            serde_json::from_value(Value::String(existing.flag_type.clone()))?;
        if flag_type != read.flag_type
            || !same(&existing.variants, &serde_json::to_value(&read.variants)?)
        {
            // They are the same in every environment, so a source of one does not change them.
            problem(key, "variants");
            continue;
        }
        let (current, version) = current_config(tx, project, key, environment).await?;
        let locked = current != read.config
            && (current.fallthrough != read.config.fallthrough || read.config.custom.is_some())
            && tx.running_with(project, key, Some(environment)).await?.is_some();
        if locked {
            // Switching off stays possible, as by hand.
            if !read.config.enabled && current.enabled {
                let mut config = current;
                config.enabled = false;
                let (flag, environment) = (key.clone(), environment.to_owned());
                let change = Change::FlagConfig { flag, environment, config, version };
                plan.changes.push(change);
                plan.managed.insert(key.clone());
            }
            problem(key, "experiment");
            continue;
        }
        plan.managed.insert(key.clone());
        if current != read.config {
            let (flag, environment) = (key.clone(), environment.to_owned());
            let change = Change::FlagConfig { flag, environment, config: read.config, version };
            plan.changes.push(change);
        }
    }
    // What was applied before and has left the file is switched off.
    for key in before.iter().filter(|key| !definition.flags.contains_key(*key)) {
        let existing = tx.flag(project, key).await?;
        if existing.is_none_or(|flag| flag.archived) {
            continue;
        }
        let (mut config, version) = current_config(tx, project, key, environment).await?;
        if config.enabled {
            config.enabled = false;
            let (flag, environment) = (key.clone(), environment.to_owned());
            plan.changes.push(Change::FlagConfig { flag, environment, config, version });
        }
    }
    Ok(Ok(plan))
}

/// Whether the environment needs the approval of a second person, so that no file may change it.
async fn protected(tx: &mut dyn Transaction, source: &GitSourceRecord) -> Result<bool> {
    let environments = tx.environments_of(&source.project, Some(&source.environment)).await?;
    Ok(environments.iter().any(|e| e.needs_approval))
}

/// Who set the source up, while they still have the right to. The other value is the problem.
async fn author(
    db: &dyn Database,
    source: &GitSourceRecord,
) -> Result<std::result::Result<Principal, Refused>> {
    let (project, environment) = (source.project.as_str(), source.environment.as_str());
    let author = match auth::author(db, &source.organization, &source.author_id).await {
        // Removed, disabled, or the token is revoked or has expired.
        Err(Error::Unauthorized) => return Ok(Err("author")),
        other => other?,
    };
    let manages = author.require_permission(Permission::ProjectManage, Some(project), None);
    let writes =
        author.require_permission(Permission::FlagsWrite, Some(project), Some(environment));
    Ok(manages.and(writes).map(|()| author).map_err(|_| "author"))
}

/// What a refused change means for the one who reads the status.
fn refusal(error: &Error) -> Refused {
    match error {
        Error::Conflict(Message::LimitReached { .. } | Message::DailyLimitReached { .. }) => {
            "limit"
        }
        Error::Invalid(message) if message.is_too_large() => "too_large",
        Error::ApprovalRequired => "protected",
        Error::Unavailable(_) | Error::Internal(_) => "internal",
        _ => "rejected",
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut hex, byte| {
        let _ = write!(hex, "{byte:02x}");
        hex
    })
}

#[derive(Clone)]
pub struct Syncer {
    pub db: Arc<dyn Database>,
    pub clock: Arc<dyn Clock>,
    pub files: Arc<dyn Files>,
}

impl Syncer {
    /// Safe to run on every replica. Never returns.
    pub async fn run(self: Arc<Self>) {
        let mut reading = JoinSet::new();
        let mut organizations: HashMap<Id, String> = HashMap::new();
        loop {
            while let Some(done) = reading.try_join_next_with_id() {
                let id = done.map_or_else(|error| error.id(), |(id, ())| id);
                organizations.remove(&id);
            }
            if let Err(error) = self.start(&mut reading, &mut organizations).await {
                warn!(%error, "flag files are not read");
            }
            tokio::time::sleep(IDLE).await;
        }
    }

    /// Reads and applies what is due, and waits until that is done.
    pub async fn sync_due(&self) -> Result<()> {
        let mut reading = JoinSet::new();
        self.start(&mut reading, &mut HashMap::new()).await?;
        while reading.join_next().await.is_some() {}
        Ok(())
    }

    /// One task for each source that is due, as far as there are places.
    async fn start(
        &self,
        reading: &mut JoinSet<()>,
        organizations: &mut HashMap<Id, String>,
    ) -> Result<()> {
        if reading.len() >= PLACES {
            return Ok(());
        }
        // More than there are places, as one organization does not get all of them.
        let now = self.clock.unix();
        for source in self.db.due_git_sources(now, 4 * PLACES as i64).await? {
            let own = organizations.values().filter(|o| **o == source.organization).count();
            if reading.len() >= PLACES || own >= PLACES_OF_ONE {
                continue;
            }
            let (syncer, organization) = (self.clone(), source.organization.clone());
            let task = reading.spawn(async move {
                if let Err(error) = syncer.sync(&source).await {
                    let (project, environment) = (&source.project, &source.environment);
                    warn!(%error, %project, %environment, "flag file not applied");
                }
            });
            organizations.insert(task.id(), organization);
        }
        Ok(())
    }

    /// Reads one source and applies its file, unless another replica is at it.
    pub async fn sync(&self, source: &GitSourceRecord) -> Result<()> {
        let now = self.clock.unix();
        let holder = Uuid::new_v4().to_string();
        if !self.db.claim_git_source(source.id, &holder, now, now + LEASE).await? {
            return Ok(());
        }
        self.read(source, &holder, false).await
    }

    /// Reads a source that `holder` has claimed. With `again`, also a file that has not
    /// changed is applied.
    pub(crate) async fn read(
        &self,
        source: &GitSourceRecord,
        holder: &str,
        again: bool,
    ) -> Result<()> {
        let result = self.look(source, holder, again).await;
        if result.is_err() {
            self.settle(source.id, holder, "internal", AGAIN).await?;
        }
        result
    }

    async fn settle(&self, id: Uuid, holder: &str, problem: &str, wait: i64) -> Result<()> {
        let now = self.clock.unix();
        Ok(self.db.settle_git_source(id, holder, problem, now, now + wait).await?)
    }

    async fn look(&self, source: &GitSourceRecord, holder: &str, again: bool) -> Result<()> {
        // What was claimed, not what was listed: it may have changed meanwhile.
        let mut tx = self.db.begin().await?;
        let Some(source) = tx.git_source(&source.project, &source.environment).await? else {
            return Ok(());
        };
        let protected = protected(&mut *tx, &source).await?;
        // Ended first, so that no reader holds one connection while it waits for another.
        tx.rollback().await?;
        // Before the request, so that the token is not sent for somebody who lost the right.
        let barred = match protected {
            true => Some("protected"),
            false => author(&*self.db, &source).await?.err(),
        };
        if let Some(problem) = barred {
            return self.settle(source.id, holder, problem, EVERY).await;
        }
        let file = self.files.get(&source.organization, &source.url, &source.token).await;
        let file = match file {
            Ok(file) => file,
            Err(problem) => {
                return self.settle(source.id, holder, &problem.code(), EVERY).await;
            }
        };
        let hash = hex(&sha256(&file));
        if !again && hash == source.content_hash {
            return self.settle(source.id, holder, "", EVERY).await;
        }
        let Some(definition) = definition(&file) else {
            return self.settle(source.id, holder, "format", EVERY).await;
        };
        let _turn = APPLIES.acquire().await;
        match self.apply(&source, holder, &hash, &definition).await {
            Ok(None) => Ok(()),
            Ok(Some(problem)) => self.settle(source.id, holder, problem, AGAIN).await,
            Err(error) => {
                let problem = refusal(&error);
                self.settle(source.id, holder, problem, AGAIN).await?;
                match problem {
                    "internal" => Err(error),
                    _ => Ok(()),
                }
            }
        }
    }

    /// Applies the file in one transaction. `Some` is why it was not, and then nothing changed.
    async fn apply(
        &self,
        source: &GitSourceRecord,
        holder: &str,
        hash: &str,
        definition: &Definition,
    ) -> Result<Option<Refused>> {
        let (project, environment) = (source.project.as_str(), source.environment.as_str());
        let mut tx = self.db.begin().await?;
        // The order of everything else: project, organization, and then what belongs to them.
        lock_project(&mut *tx, project).await?;
        let organization = source.organization.as_str();
        tx.lock_organization(organization).await?;
        // Changed or deleted, or another has taken it over.
        if !tx.hold_git_source(source.id, holder).await? {
            return Ok(None);
        }
        if organization != OPERATOR && tx.organization(organization).await?.blocked {
            return Ok(Some(""));
        }
        if protected(&mut *tx, source).await? {
            return Ok(Some("protected"));
        }
        let author = match author(&*self.db, source).await? {
            Ok(author) => author,
            Err(problem) => return Ok(Some(problem)),
        };
        let actor = format!("{} (git source)", source.author);
        tx.savepoint().await?;
        let mut with_metadata = true;
        let applied = loop {
            let plan = match plan(&mut *tx, source, &author, definition, with_metadata).await? {
                Ok(plan) => plan,
                Err(problem) => return Ok(Some(problem)),
            };
            let changed = !plan.created.is_empty() || !plan.changes.is_empty();
            let result = match changed {
                true => apply_file(&mut *tx, &actor, project, plan.created, plan.changes).await,
                false => Ok(()),
            };
            match result {
                Ok(()) => break (changed, plan.managed, plan.problems),
                // Metadata must not stop a file, as for an import.
                Err(Error::Invalid(message)) if with_metadata && message.is_too_large() => {
                    tx.undo().await?;
                    with_metadata = false;
                }
                Err(error) => return Err(error),
            }
        };
        let (changed, managed, problems) = applied;
        let problems: Vec<&FlagProblem> = problems.iter().take(PROBLEMS).collect();
        let now = self.clock.unix();
        let applied = GitSourceApplied {
            content_hash: hash,
            managed: &serde_json::to_string(&managed)?,
            flag_problems: &serde_json::to_string(&problems)?,
            now,
            next: now + EVERY,
        };
        tx.applied_git_source(source.id, holder, &applied).await?;
        if changed {
            let entry = AuditEntry {
                actor: &actor,
                action: "git_source.apply",
                project: Some(project),
                environment: Some(environment),
                target: &without_query(&source.url),
                after: Some(json!({ "content_sha256": hash, "problems": problems })),
                ..Default::default()
            };
            audit(&mut *tx, entry).await?;
        }
        tx.commit().await?;
        info!(%project, %environment, changed, "flag file applied");
        Ok(None)
    }
}
