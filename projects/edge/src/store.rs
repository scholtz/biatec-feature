//! In-memory state with a last-known-good copy in a cache.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::ErrorKind;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use arc_swap::ArcSwap;
use biatec_engine::{Condition, FlagSet};
use biatec_proto::sync::{SdkKeyKind, Snapshot, SnapshotContent};
use biatec_proto::{SCHEMA_VERSION, sha256};
use biatec_signing::{Statement, TrustedKeys};
use prost::Message;
use serde_json::Value;
use tokio::sync::{Semaphore, watch};
use tokio::time::Instant;
use tracing::{error, info, warn};

use crate::cache::{Cache, Mirror};

pub struct Experiment {
    pub id: String,
    pub key: String,
    eligibility: Condition,
}

const MAX_WAITING: usize = 10_000;

/// What a snapshot needs, wherever it comes from: the upstream, a peer or the disk.
#[derive(Default)]
pub struct Trust {
    /// Without any, signatures are not checked.
    pub keys: TrustedKeys,
    pub environment: Option<String>,
}

/// One project, ready for evaluation.
pub struct Project {
    pub snapshot: Arc<Snapshot>,
    pub definition: String,
    collect_metrics: bool,
    /// Evaluations are refused until then: see `SnapshotContent::over_free_until`.
    pub over_free_until: i64,
    pub flags: FlagSet,
    pub client_visible: HashSet<String>,
    /// When this edge started to use it.
    pub installed: Instant,
    /// Places for requests that wait for the next revision. The rest gets an
    /// answer at once, so that invented revisions cannot pile up connections
    /// or disturb other projects.
    pub waiting: Semaphore,
    experiments: HashMap<String, Experiment>,
    keys: Vec<(Vec<u8>, SdkKeyKind)>,
}

impl Project {
    fn load(snapshot: Snapshot, trust: &Trust) -> Result<Self> {
        if let Some(environment) = &trust.environment {
            ensure!(
                snapshot.environment == *environment,
                "it is for the environment '{}'",
                snapshot.environment
            );
        }
        ensure!(
            (1..=SCHEMA_VERSION).contains(&snapshot.schema_version),
            "schema version {} is not supported",
            snapshot.schema_version
        );
        ensure!(sha256(&snapshot.content) == snapshot.checksum, "checksum mismatch");
        let content = SnapshotContent::decode(snapshot.content.as_slice())?;
        if !trust.keys.is_empty() {
            let statement = Statement {
                project: &snapshot.project,
                environment: &snapshot.environment,
                revision: snapshot.revision,
                schema_version: snapshot.schema_version,
                content: &snapshot.checksum,
                definition: &sha256(&content.flag_configuration),
            };
            trust.keys.verify(&statement, &snapshot.signing_key, &snapshot.signature)?;
        }
        let flags = FlagSet::load(&content.flag_configuration)?;
        let mut experiments = HashMap::new();
        for e in content.experiments {
            match Condition::parse(&e.eligibility) {
                Ok(eligibility) => {
                    let experiment = Experiment { id: e.id, key: e.key, eligibility };
                    experiments.insert(e.flag_key, experiment);
                }
                // Losing exposure data must not stop flag delivery.
                Err(error) => warn!(experiment = e.key, %error, "experiment ignored"),
            }
        }
        Ok(Self {
            installed: Instant::now(),
            waiting: Semaphore::new(MAX_WAITING),
            keys: content.sdk_keys.into_iter().map(|k| (k.hash.clone(), k.kind())).collect(),
            client_visible: content.client_visible_flags.into_iter().collect(),
            definition: content.flag_configuration,
            collect_metrics: content.collect_metrics,
            over_free_until: content.over_free_until,
            snapshot: Arc::new(snapshot),
            flags,
            experiments,
        })
    }

    /// Metrics are worth keeping, also before an experiment starts.
    pub fn wants_metrics(&self) -> bool {
        self.collect_metrics || !self.experiments.is_empty()
    }

    /// The running experiment of a flag, whether or not this unit takes part.
    pub fn experiment(&self, flag: &str) -> Option<&Experiment> {
        self.experiments.get(flag)
    }

    /// The running experiment if this context reaches the experiment split.
    pub fn exposed(
        &self,
        flag: &str,
        context: &Value,
        now: i64,
        left: &mut u64,
    ) -> Option<&Experiment> {
        self.experiment(flag).filter(|e| e.eligibility.matches(flag, context, now, left))
    }
}

/// Everything that this edge knows. Readers take one state and get consistent
/// answers from it, because it never changes.
#[derive(Clone, Default)]
pub struct State {
    projects: BTreeMap<String, Arc<Project>>,
    keys: HashMap<Vec<u8>, (String, SdkKeyKind)>,
    /// Everything that the disk, a peer or the upstream has is here.
    synced: bool,
    /// There is also something to serve, or certainly nothing. Stays true.
    ready: bool,
    /// Projects that the upstream has, once it has sent all of them.
    expected: Option<Vec<String>>,
    /// The last of those lists, also after the connection is lost. A cache or a
    /// peer that is behind must not bring back what is not in it.
    last_list: Option<Vec<String>>,
    /// The upstream itself may be out of date.
    uncertain: bool,
    /// Projects whose last snapshot from the upstream was not usable.
    rejected: HashSet<String>,
}

impl State {
    pub fn projects(&self) -> impl Iterator<Item = &Arc<Project>> {
        self.projects.values()
    }

    pub fn project(&self, name: &str) -> Option<Arc<Project>> {
        self.projects.get(name).cloned()
    }

    /// Finds the project and permissions of an SDK key.
    pub fn authenticate(&self, key: &str) -> Option<(Arc<Project>, SdkKeyKind)> {
        let (project, kind) = self.keys.get(&sha256(key))?;
        Some((self.project(project)?, *kind))
    }

    /// Whether a key or project that is not in this state certainly does not
    /// exist. Otherwise the state may be old, or a project is missing.
    pub fn is_complete(&self) -> bool {
        !self.uncertain
            && self.rejected.is_empty()
            && self
                .expected
                .as_ref()
                .is_some_and(|names| names.iter().all(|n| self.projects.contains_key(n)))
    }

    /// Names of all projects that exist, also of those without a usable state.
    pub fn known_projects(&self) -> Option<BTreeSet<String>> {
        let expected = self.expected.as_ref()?;
        Some(expected.iter().chain(self.projects.keys()).cloned().collect())
    }
}

pub struct Store {
    state: ArcSwap<State>,
    /// Serialises writers; readers never wait.
    write: Mutex<()>,
    changes: watch::Sender<u64>,
    cache: Option<Box<dyn Cache>>,
    trust: Trust,
    /// By `id` of the project. An empty one stands for the list of projects.
    errors: Mutex<BTreeMap<String, String>>,
}

impl Store {
    /// Starts empty. `restore` reads the cache.
    pub fn new(cache: Option<Box<dyn Cache>>, trust: Trust) -> Self {
        Self {
            state: ArcSwap::default(),
            write: Mutex::new(()),
            changes: watch::Sender::new(0),
            cache,
            trust,
            errors: Mutex::default(),
        }
    }

    pub fn has_cache(&self) -> bool {
        self.cache.is_some()
    }

    /// Takes from the cache the projects that are missing here. Blocks as long as
    /// the cache does. Returns whether everything could be read; if not, it is
    /// worth trying again.
    pub fn restore(&self) -> bool {
        let Some(cache) = &self.cache else { return true };
        let ids = match cache.ids() {
            Ok(ids) => ids,
            Err(error) => {
                error!(%error, "stored snapshots are not usable, continuing without them");
                return false;
            }
        };
        let (mut restored, mut failures, mut complete) = (0, 0, true);
        for id in ids {
            let bytes = match cache.read(&id) {
                Ok(bytes) => bytes,
                // Removed in the meantime.
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                Err(error) => {
                    warn!(id, %error, "stored snapshot cannot be read");
                    complete = false;
                    failures += 1;
                    // A cache that does not answer takes its time for each entry.
                    if failures == 3 {
                        break;
                    }
                    continue;
                }
            };
            failures = 0;
            let loaded = Snapshot::decode(bytes.as_slice())
                .context("decode")
                .and_then(|snapshot| Project::load(snapshot, &self.trust))
                .and_then(|project| self.fill(Arc::new(project), false));
            match loaded {
                Ok(added) => restored += usize::from(added),
                Err(error) => {
                    warn!(id, "ignoring stored snapshot: {error:#}");
                    // Of no interest if the project has come another way.
                    if !self.state().projects.keys().any(|name| self::id(name) == id) {
                        let message = format!("stored snapshot refused: {error:#}");
                        lock(&self.errors).insert(id, message);
                    }
                }
            }
        }
        if restored > 0 {
            self.set_ready();
            info!(projects = restored, "loaded stored snapshots");
        }
        complete
    }

    pub fn state(&self) -> Arc<State> {
        self.state.load_full()
    }

    /// Replaces the state, unless the update fails, and wakes everybody who
    /// follows it.
    fn update(&self, change: impl FnOnce(&mut State) -> Result<()>) -> Result<()> {
        let guard = lock(&self.write);
        let mut state = State::clone(&self.state.load());
        change(&mut state)?;
        let nothing_exists = state.expected.as_ref().is_some_and(Vec::is_empty);
        state.ready |= state.synced && (nothing_exists || !state.projects.is_empty());
        state.keys = state
            .projects
            .iter()
            .flat_map(|(name, p)| p.keys.iter().map(|(h, k)| (h.clone(), (name.clone(), *k))))
            .collect();
        // While no other change can come in between.
        self.mirror(&state);
        self.state.store(Arc::new(state));
        drop(guard);
        self.changes.send_modify(|n| *n += 1);
        Ok(())
    }

    /// A shared cache is only written by a replica that knows from its upstream
    /// which projects exist. A list without any must not empty the cache.
    fn mirror(&self, state: &State) {
        let Some(cache) = &self.cache else { return };
        let list = state.expected.as_ref().filter(|names| !state.uncertain && !names.is_empty());
        cache.mirror(list.map(|names| {
            let current = |name: &&String| !state.rejected.contains(*name);
            let entry =
                |name: &String| Some((id(name), state.projects.get(name)?.snapshot.clone()));
            let mut refused: Vec<String> = state.rejected.iter().cloned().collect();
            refused.sort();
            Mirror {
                entries: state.projects.keys().filter(current).filter_map(entry).collect(),
                listed: names.iter().chain(&refused).map(|name| id(name)).collect(),
                refused,
            }
        }));
    }

    /// Waits until the cache has what it was told. Blocks. False if it gave up.
    pub fn flush_cache(&self, within: Duration) -> bool {
        self.cache.as_ref().is_none_or(|cache| cache.flush(within))
    }

    /// Validates and activates a snapshot. On error the previous one stays.
    pub fn install(&self, snapshot: Snapshot, persist: bool) -> Result<()> {
        let name = snapshot.project.clone();
        let revision = snapshot.revision;
        let project = match Project::load(snapshot, &self.trust) {
            Ok(project) => project,
            Err(error) => {
                let message = format!("snapshot {name}@{revision} rejected: {error:#}");
                error!("{message}");
                lock(&self.errors).insert(id(&name), message);
                self.update(|state| {
                    state.rejected.insert(name);
                    Ok(())
                })?;
                return Err(error);
            }
        };
        self.activate(project, persist)?;
        lock(&self.errors).remove(&id(&name));
        Ok(())
    }

    fn activate(&self, project: Project, persist: bool) -> Result<()> {
        let project = Arc::new(project);
        let (name, revision) = (project.snapshot.project.clone(), project.snapshot.revision);
        self.update(|state| {
            state.rejected.remove(&name);
            if persist {
                self.persist(&project.snapshot);
            }
            state.projects.insert(name.clone(), project);
            Ok(())
        })?;
        info!(project = name, revision, "snapshot active");
        Ok(())
    }

    /// Uses a snapshot of a peer, unless the upstream has already sent the
    /// project or a list without it. Its state is at least as recent.
    pub fn install_missing(&self, snapshot: Snapshot) -> Result<()> {
        let project = Arc::new(Project::load(snapshot, &self.trust)?);
        self.fill(project, true)?;
        Ok(())
    }

    /// Adds the project if it is missing and still exists. Returns whether it did.
    fn fill(&self, project: Arc<Project>, persist: bool) -> Result<bool> {
        let name = project.snapshot.project.clone();
        let mut added = false;
        self.update(|state| {
            let deleted = state.last_list.as_ref().is_some_and(|names| !names.contains(&name));
            if !deleted && !state.projects.contains_key(&name) {
                if persist {
                    self.persist(&project.snapshot);
                }
                if !state.rejected.contains(&name) {
                    lock(&self.errors).remove(&id(&name));
                }
                state.projects.insert(name, project);
                added = true;
            }
            Ok(())
        })?;
        Ok(added)
    }

    #[cfg(test)]
    pub fn retain(&self, names: &[String]) -> Result<()> {
        self.retain_from(names, true)
    }

    /// Drops projects that no longer exist upstream.
    /// `certain` is false when the upstream may be out of date itself.
    pub fn retain_from(&self, names: &[String], certain: bool) -> Result<()> {
        self.update(|state| {
            let had_some = !state.projects.is_empty() || !lock(&self.errors).is_empty();
            if names.is_empty() && had_some {
                // Every environment has at least the project of this product itself, so this
                // is more likely a broken or empty upstream database than the
                // deletion of every project.
                bail!("upstream reports no projects, keeping the current ones");
            }
            state.projects.retain(|name, _| {
                let keep = names.contains(name);
                if !keep {
                    info!(project = name, "project removed");
                }
                keep
            });
            self.forget_except(names);
            state.rejected.retain(|name| names.contains(name));
            // The upstream has sent everything that differs. What it did not send again
            // is in order.
            let missing = |name: &&String| {
                !state.projects.contains_key(*name) || state.rejected.contains(*name)
            };
            let missing: HashSet<String> = names.iter().filter(missing).map(|n| id(n)).collect();
            lock(&self.errors).retain(|id, _| missing.contains(id));
            state.expected = Some(names.to_vec());
            state.last_list = Some(names.to_vec());
            state.uncertain = !certain;
            state.synced = true;
            Ok(())
        })
    }

    /// Also those of projects that were refused at the start: with other keys they
    /// would come back.
    fn forget_except(&self, names: &[String]) {
        let Some(cache) = self.cache.as_ref().filter(|_| !names.is_empty()) else { return };
        let kept: Vec<String> = names.iter().map(|name| id(name)).collect();
        if let Err(error) = cache.keep(&kept) {
            warn!(%error, "stored snapshots of removed projects could not be deleted");
        }
    }

    /// The snapshot is used also when it cannot be stored.
    fn persist(&self, snapshot: &Snapshot) {
        let Some(cache) = &self.cache else { return };
        if let Err(error) = cache.write(&id(&snapshot.project), &snapshot.encode_to_vec()) {
            error!(%error, "snapshot could not be stored");
        }
    }

    /// The sender has nothing more. If it had nothing at all, the edge goes on
    /// waiting for a complete state.
    pub fn set_ready(&self) {
        let _ = self.update(|state| {
            state.synced |= !state.projects.is_empty();
            Ok(())
        });
    }

    /// The upstream does not know which projects exist.
    pub fn uncertain(&self) {
        let _ = self.update(|state| {
            state.expected = None;
            Ok(())
        });
    }

    /// The upstream may have changed without this edge noticing it. It sends
    /// everything again that this edge does not have, also what was rejected.
    pub fn disconnected(&self) {
        let _ = self.update(|state| {
            state.expected = None;
            state.rejected.clear();
            Ok(())
        });
    }

    pub fn checks_signatures(&self) -> bool {
        !self.trust.keys.is_empty()
    }

    pub fn is_ready(&self) -> bool {
        self.state.load().ready
    }

    pub fn changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }

    pub fn last_error(&self) -> String {
        // A few are enough to find the reason.
        let errors: Vec<_> = lock(&self.errors).values().take(5).cloned().collect();
        errors.join("; ")
    }

    pub fn set_error(&self, message: String) {
        lock(&self.errors).insert(String::new(), message);
    }

    pub fn projects(&self) -> Vec<Arc<Project>> {
        self.state.load().projects().cloned().collect()
    }

    pub fn project(&self, name: &str) -> Option<Arc<Project>> {
        self.state.load().project(name)
    }

    pub fn authenticate(&self, key: &str) -> Option<(Arc<Project>, SdkKeyKind)> {
        self.state.load().authenticate(key)
    }
}

/// In the cache. Hashing keeps names from upstream out of the file system.
fn id(project: &str) -> String {
    sha256(project)[..16].iter().map(|b| format!("{b:02x}")).collect()
}

/// The guarded values stay consistent even if a holder panicked.
pub fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    use biatec_proto::sync::SdkKey;
    use biatec_signing::Signer;

    use crate::cache::{Files, tests::Memory};

    impl Store {
        /// Checks no signatures and forgets everything.
        pub fn empty() -> Self {
            Self::new(None, Trust::default())
        }

        fn with(cache: impl Cache + 'static) -> Self {
            let store = Self::new(Some(Box::new(cache)), Trust::default());
            store.restore();
            store
        }
    }

    pub fn snapshot(project: &str, revision: u64, flags: &str) -> Snapshot {
        let key = |key: &str, kind: SdkKeyKind| SdkKey { hash: sha256(key), kind: kind.into() };
        let content = SnapshotContent {
            flag_configuration: flags.into(),
            client_visible_flags: vec!["public".into()],
            sdk_keys: vec![
                key(&format!("server-{project}"), SdkKeyKind::Server),
                key(&format!("client-{project}"), SdkKeyKind::Client),
            ],
            experiments: vec![],
            collect_metrics: false,
            over_free_until: 0,
        }
        .encode_to_vec();
        Snapshot {
            schema_version: 1,
            project: project.into(),
            environment: "test".into(),
            revision,
            checksum: sha256(&content),
            content,
            ..Default::default()
        }
    }

    pub fn signed(mut snapshot: Snapshot, signer: &Signer) -> Snapshot {
        let content = SnapshotContent::decode(snapshot.content.as_slice()).unwrap();
        let statement = Statement {
            project: &snapshot.project,
            environment: &snapshot.environment,
            revision: snapshot.revision,
            schema_version: snapshot.schema_version,
            content: &snapshot.checksum,
            definition: &sha256(&content.flag_configuration),
        };
        snapshot.signature = signer.sign(&statement).unwrap();
        snapshot.signing_key = signer.public_key().id().into();
        snapshot
    }

    pub fn signer() -> Signer {
        "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=".parse().unwrap()
    }

    fn trusting(signer: &Signer, cache: &Memory) -> Store {
        let keys = signer.public_key().to_string().parse().unwrap();
        let trust = Trust { keys, environment: Some("test".into()) };
        let store = Store::new(Some(Box::new(cache.clone())), trust);
        store.restore();
        store
    }

    #[test]
    fn only_signed_snapshots_of_the_environment_are_used() {
        let signer = signer();
        let cache = Memory::default();
        let store = trusting(&signer, &cache);
        store.install(signed(snapshot("shop", 1, FLAGS), &signer), true).unwrap();

        let mut relabelled = signed(snapshot("shop", 2, FLAGS), &signer);
        relabelled.revision = 3;
        let mut exchanged = signed(snapshot("shop", 4, FLAGS), &signer);
        exchanged.content = snapshot("shop", 4, "{\"flags\":{}}").content;
        exchanged.checksum = sha256(&exchanged.content);
        let mut elsewhere = snapshot("shop", 5, FLAGS);
        elsewhere.environment = "staging".into();
        let elsewhere = signed(elsewhere, &signer);
        for bad in [snapshot("shop", 6, FLAGS), relabelled, exchanged, elsewhere] {
            store.install(bad.clone(), true).unwrap_err();
            assert!(!store.last_error().is_empty());
            let mut other = bad;
            other.project = "other".into();
            store.install_missing(other).unwrap_err();
            assert_eq!(store.projects().len(), 1);
            assert_eq!(store.project("shop").unwrap().snapshot.revision, 1);
        }

        // The cache is checked as well.
        let from_cache = || {
            let restarted = trusting(&signer, &cache);
            let count = restarted.projects().len();
            assert_eq!(restarted.last_error().is_empty(), count > 0);
            count
        };
        assert_eq!(from_cache(), 1);
        Store::with(cache.clone()).install(snapshot("shop", 9, FLAGS), true).unwrap();
        assert_eq!(from_cache(), 0);
        // The project is deleted while its entry is not trusted.
        trusting(&signer, &cache).retain(&["other".into()]).unwrap();
        assert_eq!(Store::with(cache).projects().len(), 0);
    }

    pub const FLAGS: &str = r#"{"flags":{
        "public":{"state":"ENABLED","variants":{"on":true,"off":false},"defaultVariant":"on"},
        "secret":{"state":"ENABLED","variants":{"on":true,"off":false},"defaultVariant":"off"}}}"#;

    #[test]
    fn invalid_snapshots_never_replace_good_ones() {
        let store = Store::empty();
        store.install(snapshot("shop", 1, FLAGS), false).unwrap();
        let mut tampered = snapshot("shop", 2, FLAGS);
        tampered.content.push(0);
        let mut future = snapshot("shop", 3, FLAGS);
        future.schema_version = SCHEMA_VERSION + 1;
        for bad in [tampered, future, snapshot("shop", 4, "{"), snapshot("shop", 5, "{}")] {
            store.install(bad, false).unwrap_err();
            assert_eq!(store.project("shop").unwrap().snapshot.revision, 1);
            assert!(!store.last_error().is_empty());
        }
        // An error stays until its own project is repaired or deleted.
        store.install(snapshot("web", 1, FLAGS), false).unwrap();
        assert!(store.last_error().contains("shop@5"));
        store.install(snapshot("web", 2, "{"), false).unwrap_err();
        store.install(snapshot("shop", 6, FLAGS), false).unwrap();
        assert!(store.last_error().starts_with("snapshot web@2"));
        store.retain(&["shop".into()]).unwrap();
        assert_eq!(store.last_error(), "");
        // The upstream takes a change back and has nothing to send after that.
        store.install(snapshot("shop", 7, "{"), false).unwrap_err();
        store.disconnected();
        store.retain(&["shop".into()]).unwrap();
        assert_eq!(store.last_error(), "");
    }

    #[test]
    fn unknown_keys_are_certain_only_with_the_state_of_the_upstream() {
        let store = Store::empty();
        store.install(snapshot("a", 1, FLAGS), false).unwrap();
        store.set_ready();
        assert!(!store.state().is_complete(), "from the disk or a peer");
        store.install(snapshot("b", 1, "{"), false).unwrap_err();
        let both = ["a".into(), "b".into()];
        store.retain(&both).unwrap();
        assert!(!store.state().is_complete(), "b is missing");
        store.install(snapshot("b", 2, FLAGS), false).unwrap();
        assert!(store.state().is_complete());
        store.install(snapshot("b", 3, "{"), false).unwrap_err();
        assert!(!store.state().is_complete(), "b is old");
        store.retain(&["a".into()]).unwrap();
        assert!(store.state().is_complete());
        store.install(snapshot("a", 9, "{"), false).unwrap_err();
        store.uncertain();
        store.retain(&["a".into()]).unwrap();
        assert!(!store.state().is_complete(), "the same connection");
        store.disconnected();
        store.retain(&["a".into()]).unwrap();
        assert!(store.state().is_complete(), "the upstream went back to the old revision");
        store.disconnected();
        assert!(!store.state().is_complete());
        assert!(store.is_ready());
    }

    #[test]
    fn an_edge_without_usable_flags_is_not_ready() {
        let store = Store::empty();
        store.set_ready();
        assert!(!store.is_ready());
        store.install(snapshot("a", 1, "{"), false).unwrap_err();
        store.retain(&["a".into()]).unwrap();
        assert!(!store.is_ready());
        store.install(snapshot("a", 2, FLAGS), false).unwrap();
        assert!(store.is_ready());

        let nothing = Store::empty();
        nothing.retain(&[]).unwrap();
        assert!(nothing.is_ready(), "a new installation has no projects");
    }

    #[test]
    fn a_peer_only_fills_gaps() {
        let store = Store::empty();
        store.install(snapshot("a", 5, FLAGS), false).unwrap();
        store.install_missing(snapshot("a", 4, FLAGS)).unwrap();
        assert_eq!(store.project("a").unwrap().snapshot.revision, 5);
        store.install(snapshot("b", 2, "{"), false).unwrap_err();
        store.retain(&["a".into(), "b".into()]).unwrap();
        store.install_missing(snapshot("deleted", 1, FLAGS)).unwrap();
        store.install_missing(snapshot("b", 1, FLAGS)).unwrap();
        assert!(store.project("deleted").is_none() && store.project("b").is_some());
        assert!(!store.state().is_complete(), "b is old");
        assert_eq!(store.state().known_projects().unwrap().len(), 2);
    }

    #[test]
    fn restart_uses_disk_and_skips_corrupt_files() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let store = Store::with(Files::new(dir.clone()));
        store.install(snapshot("a", 7, FLAGS), true).unwrap();
        store.install(snapshot("b", 1, FLAGS), true).unwrap();
        assert!(!store.is_ready(), "the upstream may have more projects");
        std::fs::write(dir.join("broken.snap"), b"garbage").unwrap();

        let restarted = Store::with(Files::new(dir.clone()));
        assert!(restarted.is_ready());
        assert_eq!(restarted.project("a").unwrap().snapshot.revision, 7);
        assert!(restarted.authenticate("server-b").is_some());

        restarted.retain(&["a".into()]).unwrap();
        assert!(restarted.authenticate("server-b").is_none());
        assert_eq!(Store::with(Files::new(dir.clone())).projects().len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The edge serves what it has. After a restart it starts with what was stored last.
    #[test]
    fn a_full_disk_does_not_stop_changes() {
        let cache = Memory::default();
        let store = Store::with(cache.clone());
        store.install(snapshot("a", 1, FLAGS), true).unwrap();
        cache.full.store(true, Ordering::Relaxed);
        store.install(snapshot("a", 2, FLAGS), true).unwrap();
        store.install_missing(snapshot("b", 1, FLAGS)).unwrap();
        assert_eq!(store.project("a").unwrap().snapshot.revision, 2);
        assert!(store.project("b").is_some() && store.last_error().is_empty());
        let restarted = Store::with(cache.clone());
        assert_eq!(restarted.projects().len(), 1);
        assert_eq!(restarted.project("a").unwrap().snapshot.revision, 1);

        cache.full.store(false, Ordering::Relaxed);
        store.install(snapshot("a", 3, FLAGS), true).unwrap();
        assert_eq!(Store::with(cache).project("a").unwrap().snapshot.revision, 3);
    }

    #[test]
    fn the_cache_only_fills_gaps_and_can_be_read_later() {
        let cache = Memory::default();
        let writer = Store::with(cache.clone());
        writer.install(snapshot("a", 1, FLAGS), true).unwrap();
        writer.install(snapshot("b", 1, FLAGS), true).unwrap();
        writer.install(snapshot("gone", 1, FLAGS), true).unwrap();

        cache.down.store(true, Ordering::Relaxed);
        let store = Store::new(Some(Box::new(cache.clone())), Trust::default());
        assert!(!store.restore() && !store.is_ready(), "the cache does not answer");
        // The upstream answers first, and the cache comes back after it.
        store.install(snapshot("a", 5, FLAGS), false).unwrap();
        store.retain_from(&["a".into(), "b".into()], true).unwrap();
        cache.down.store(false, Ordering::Relaxed);
        cache.unreadable.store(true, Ordering::Relaxed);
        assert!(!store.restore(), "entries cannot be read");
        cache.unreadable.store(false, Ordering::Relaxed);
        assert!(store.restore());
        assert_eq!(store.project("a").unwrap().snapshot.revision, 5);
        // The entry of "gone" is still there, because it could not be deleted.
        assert!(store.project("b").is_some() && store.project("gone").is_none());
        assert!(store.state().is_complete() && store.is_ready());
        assert!(Store::empty().restore(), "without a cache there is nothing to repeat");
    }

    #[test]
    fn a_cache_read_later_does_not_bring_back_a_removed_project() {
        let cache = Memory::default();
        let writer = Store::with(cache.clone());
        writer.install(snapshot("a", 1, FLAGS), true).unwrap();
        writer.install(snapshot("removed", 1, FLAGS), true).unwrap();
        cache.down.store(true, Ordering::Relaxed);
        let store = Store::new(Some(Box::new(cache.clone())), Trust::default());
        assert!(!store.restore());
        // The upstream answers and is lost again before the cache is back.
        store.retain(&["a".into()]).unwrap();
        store.disconnected();
        cache.down.store(false, Ordering::Relaxed);
        assert!(store.restore());
        assert!(store.project("a").is_some() && store.project("removed").is_none());
    }

    #[test]
    fn a_bad_entry_is_no_error_for_a_project_that_came_another_way() {
        let cache = Memory::default();
        cache.entries.lock().unwrap().insert(id("a"), b"garbage".into());
        let store = Store::new(Some(Box::new(cache)), Trust::default());
        store.install(snapshot("a", 1, FLAGS), false).unwrap();
        assert!(store.restore());
        assert_eq!(store.last_error(), "");
    }

    #[test]
    fn an_empty_upstream_does_not_erase_flags() {
        let store = Store::empty();
        store.install(snapshot("shop", 1, FLAGS), false).unwrap();
        assert!(store.retain(&[]).is_err());
        assert_eq!(store.projects().len(), 1);
    }
}
