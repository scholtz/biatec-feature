//! In-memory state with a last-known-good copy on disk.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use arc_swap::ArcSwap;
use biatec_engine::{Condition, FlagSet};
use biatec_proto::sync::{SdkKeyKind, Snapshot, SnapshotContent};
use biatec_proto::{SCHEMA_VERSION, sha256};
use biatec_signing::{Statement, TrustedKeys};
use prost::Message;
use serde_json::Value;
use tokio::sync::{Semaphore, watch};
use tracing::{error, info, warn};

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
            snapshot: Arc::new(snapshot),
            flags,
            experiments,
        })
    }

    pub fn has_experiments(&self) -> bool {
        !self.experiments.is_empty()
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
    /// The last list of the upstream, also after the connection is lost.
    last_expected: Option<Vec<String>>,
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

    /// Whether the upstream has ever sent everything that it has.
    pub fn had_list(&self) -> bool {
        self.last_expected.is_some()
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
    dir: Option<PathBuf>,
    trust: Trust,
    /// By `id` of the project. An empty one stands for the list of projects.
    errors: Mutex<BTreeMap<String, String>>,
    /// Ids of projects that this edge had to refuse, wherever they came from.
    refused: Mutex<HashSet<String>>,
    /// The disk alone was not enough at the start, so somebody else has to say when
    /// this edge is ready.
    pub incomplete_disk: AtomicBool,
    /// There are no neighbours that could deliver them.
    alone: AtomicBool,
}

impl Store {
    #[cfg(test)]
    pub fn open(dir: Option<PathBuf>) -> Self {
        Self::with_trust(dir, Trust::default())
    }

    pub fn with_trust(dir: Option<PathBuf>, trust: Trust) -> Self {
        let store = Self {
            state: ArcSwap::default(),
            write: Mutex::new(()),
            changes: watch::Sender::new(0),
            dir,
            trust,
            errors: Mutex::default(),
            refused: Mutex::default(),
            incomplete_disk: AtomicBool::new(false),
            alone: AtomicBool::new(false),
        };
        store.load_from_disk();
        store
    }

    fn load_from_disk(&self) {
        let Some(dir) = &self.dir else { return };
        if let Err(error) = std::fs::create_dir_all(dir) {
            error!(%error, "data directory is not usable, continuing without it");
            return;
        }
        let files = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|f| f.path());
        for path in files.filter(|p| p.extension().is_some_and(|e| e == "snap")) {
            let loaded = std::fs::read(&path)
                .context("read")
                .and_then(|bytes| Snapshot::decode(bytes.as_slice()).context("decode"))
                .and_then(|snapshot| Project::load(snapshot, &self.trust))
                .and_then(|project| self.activate(project, false));
            if let Err(error) = loaded {
                warn!(path = %path.display(), "ignoring stored snapshot: {error:#}");
                // The name of the file is the id, also when nothing in it can be read.
                let id = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                lock(&self.refused).insert(id.clone());
                lock(&self.errors).insert(id, format!("stored snapshot refused: {error:#}"));
            }
        }
        // Otherwise the neighbours get a chance to deliver the rest first.
        if lock(&self.refused).is_empty() {
            self.set_ready();
        } else {
            self.incomplete_disk.store(true, Ordering::Relaxed);
        }
        info!(projects = self.projects().len(), "loaded snapshots from disk");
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
        // As long as something is missing, the neighbours are asked first.
        state.synced |= state.expected.is_some() && self.has_everything_in(&state);
        let nothing_exists = state.expected.as_ref().is_some_and(Vec::is_empty);
        state.ready |= state.synced && (nothing_exists || !state.projects.is_empty());
        state.keys = state
            .projects
            .iter()
            .flat_map(|(name, p)| p.keys.iter().map(|(h, k)| (h.clone(), (name.clone(), *k))))
            .collect();
        self.state.store(Arc::new(state));
        drop(guard);
        self.changes.send_modify(|n| *n += 1);
        Ok(())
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
                lock(&self.refused).insert(id(&name));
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
    /// project or a list without it. Its state is at least as recent. A project that
    /// was created after the last list waits for the upstream too: a neighbour cannot
    /// tell it from a deleted one, whose keys must not work again.
    pub fn install_missing(&self, snapshot: Snapshot) -> Result<()> {
        let name = snapshot.project.clone();
        let wanted = |state: &State| {
            let listed = state.last_expected.as_ref().is_none_or(|names| names.contains(&name));
            listed && !state.projects.contains_key(&name)
        };
        if !wanted(&self.state()) {
            return Ok(());
        }
        let project = Project::load(snapshot, &self.trust).inspect_err(|_| {
            lock(&self.refused).insert(id(&name));
        })?;
        let project = Arc::new(project);
        self.update(|state| {
            if wanted(state) {
                self.persist(&project.snapshot);
                if !state.rejected.contains(&name) {
                    lock(&self.errors).remove(&id(&name));
                }
                state.projects.insert(name.clone(), project);
            }
            Ok(())
        })
    }

    #[cfg(test)]
    pub fn retain(&self, names: &[String]) -> Result<()> {
        self.retain_from(names, true)
    }

    /// Drops projects that no longer exist upstream.
    /// `certain` is false when the upstream may be out of date itself.
    pub fn retain_from(&self, names: &[String], certain: bool) -> Result<()> {
        self.update(|state| {
            let had_some = !state.projects.is_empty() || !lock(&self.refused).is_empty();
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
            self.remove_files_except(names);
            state.rejected.retain(|name| names.contains(name));
            // The upstream has sent everything that differs. What it did not send again
            // is in order.
            let missing = |name: &&String| {
                !state.projects.contains_key(*name) || state.rejected.contains(*name)
            };
            let missing: HashSet<String> = names.iter().filter(missing).map(|n| id(n)).collect();
            lock(&self.errors).retain(|id, _| missing.contains(id));
            lock(&self.refused).retain(|id| missing.contains(id));
            state.expected = Some(names.to_vec());
            state.last_expected = Some(names.to_vec());
            state.uncertain = !certain;
            Ok(())
        })
    }

    /// Also those of projects that were refused at the start: with other keys they
    /// would come back.
    fn remove_files_except(&self, names: &[String]) {
        let Some(dir) = self.dir.as_ref().filter(|_| !names.is_empty()) else { return };
        let kept: HashSet<PathBuf> = names.iter().filter_map(|name| self.path(name)).collect();
        for file in std::fs::read_dir(dir).into_iter().flatten().flatten().map(|f| f.path()) {
            if file.extension().is_some_and(|e| e == "snap") && !kept.contains(&file) {
                let _ = std::fs::remove_file(file);
            }
        }
    }

    fn path(&self, project: &str) -> Option<PathBuf> {
        self.dir.as_ref().map(|dir| dir.join(id(project) + ".snap"))
    }

    fn persist(&self, snapshot: &Snapshot) {
        let Some(path) = self.path(&snapshot.project) else { return };
        if let Err(error) = write_atomically(&path, &snapshot.encode_to_vec()) {
            error!(%error, "snapshot could not be stored on disk");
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

    /// Whether a neighbour could still have something that this edge lacks.
    pub fn needs_peers(&self) -> bool {
        !self.is_ready() || !self.has_everything()
    }

    /// This edge has no neighbours to wait for.
    pub fn set_alone(&self) {
        self.alone.store(true, Ordering::Relaxed);
        self.set_ready();
    }

    /// Whether nothing is missing that a neighbour could deliver.
    pub fn has_everything(&self) -> bool {
        self.has_everything_in(&self.state())
    }

    fn has_everything_in(&self, state: &State) -> bool {
        let present: HashSet<String> = state.projects.keys().map(|name| id(name)).collect();
        self.alone.load(Ordering::Relaxed) || lock(&self.refused).is_subset(&present)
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

/// Hashing keeps names from upstream out of the file system.
fn id(project: &str) -> String {
    sha256(project)[..16].iter().map(|b| format!("{b:02x}")).collect()
}

fn write_atomically(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let temporary = path.with_extension("tmp");
    let mut file = std::fs::File::create(&temporary)?;
    file.write_all(data)?;
    file.sync_all()?;
    std::fs::rename(temporary, path)
}

/// The guarded values stay consistent even if a holder panicked.
pub fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub fn unix_now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use biatec_proto::sync::SdkKey;
    use biatec_signing::Signer;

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

    pub fn trusting(signer: &Signer, dir: Option<PathBuf>) -> Store {
        let keys = signer.public_key().to_string().parse().unwrap();
        Store::with_trust(dir, Trust { keys, environment: Some("test".into()) })
    }

    #[test]
    fn only_signed_snapshots_of_the_environment_are_used() {
        let signer = signer();
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let store = trusting(&signer, Some(dir.clone()));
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

        // The disk is checked as well.
        let from_disk = || {
            let restarted = trusting(&signer, Some(dir.clone()));
            let count = restarted.projects().len();
            assert_eq!(restarted.last_error().is_empty(), count > 0);
            count
        };
        assert_eq!(from_disk(), 1);
        Store::open(Some(dir.clone())).install(snapshot("shop", 9, FLAGS), true).unwrap();
        assert_eq!(from_disk(), 0);
        // The project is deleted while its file is not trusted.
        trusting(&signer, Some(dir.clone())).retain(&["other".into()]).unwrap();
        assert_eq!(Store::open(Some(dir.clone())).projects().len(), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    pub const FLAGS: &str = r#"{"flags":{
        "public":{"state":"ENABLED","variants":{"on":true,"off":false},"defaultVariant":"on"},
        "secret":{"state":"ENABLED","variants":{"on":true,"off":false},"defaultVariant":"off"}}}"#;

    #[test]
    fn invalid_snapshots_never_replace_good_ones() {
        let store = Store::open(None);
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
        let store = Store::open(None);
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
        let store = Store::open(None);
        store.set_ready();
        assert!(!store.is_ready());
        store.install(snapshot("a", 1, "{"), false).unwrap_err();
        store.retain(&["a".into()]).unwrap();
        assert!(!store.is_ready());
        store.install(snapshot("a", 2, FLAGS), false).unwrap();
        assert!(store.is_ready());

        let nothing = Store::open(None);
        nothing.retain(&[]).unwrap();
        assert!(nothing.is_ready(), "a new installation has no projects");
    }

    #[test]
    fn a_peer_only_fills_gaps() {
        let store = Store::open(None);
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
        store.disconnected();
        store.install_missing(snapshot("deleted", 1, FLAGS)).unwrap();
        assert!(store.project("deleted").is_none(), "the neighbour did not hear of it");
        store.install_missing(snapshot("deleted", 1, "{")).unwrap();
        assert!(!store.needs_peers(), "nobody wants it");
    }

    #[test]
    fn restart_uses_disk_and_skips_corrupt_files() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let store = Store::open(Some(dir.clone()));
        store.install(snapshot("a", 7, FLAGS), true).unwrap();
        store.install(snapshot("b", 1, FLAGS), true).unwrap();
        assert!(!store.is_ready(), "the upstream may have more projects");
        std::fs::write(dir.join("broken.snap"), b"garbage").unwrap();

        let restarted = Store::open(Some(dir.clone()));
        assert!(!restarted.is_ready() && restarted.needs_peers(), "a neighbour may have the rest");
        restarted.retain(&[]).unwrap_err();
        restarted.set_ready();
        assert!(restarted.is_ready() && restarted.needs_peers());
        assert_eq!(restarted.project("a").unwrap().snapshot.revision, 7);
        assert!(restarted.authenticate("server-b").is_some());

        restarted.retain(&["a".into()]).unwrap();
        assert!(restarted.authenticate("server-b").is_none());
        assert_eq!(Store::open(Some(dir.clone())).projects().len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_empty_upstream_does_not_erase_flags() {
        let store = Store::open(None);
        store.install(snapshot("shop", 1, FLAGS), false).unwrap();
        assert!(store.retain(&[]).is_err());
        assert_eq!(store.projects().len(), 1);
    }
}
