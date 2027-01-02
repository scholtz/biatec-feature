//! Follows the control plane (or a parent edge), and copies from peers.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use biatec_proto::SCHEMA_VERSION;
use biatec_proto::backoff::Backoff;
use biatec_proto::sync::watch_response::Message;
use biatec_proto::sync::{ReportStatusRequest, WatchRequest};
use biatec_proto::watch::{HEARTBEAT, signature_hash};
use futures::StreamExt;
use futures::stream::BoxStream;
use tokio::sync::Mutex;
use tokio::time::{sleep, timeout};
use tracing::{info, warn};

use crate::events::Events;
use crate::source::{self, Error, Peers, Source};
use crate::store::Store;

/// Reports that one `flush` sends at most.
const MAX_BATCHES: usize = 20;

pub struct Upstream {
    source: Arc<dyn Source>,
    pub connected: AtomicBool,
    instance_id: String,
    store: Arc<Store>,
    events: Arc<Events>,
    /// Only one at a time sends events: who confirms must have sent the pending batch.
    sending: Mutex<()>,
}

impl Upstream {
    pub fn new(
        source: Arc<dyn Source>,
        instance_id: String,
        store: Arc<Store>,
        events: Arc<Events>,
    ) -> Self {
        let (connected, sending) = (AtomicBool::new(false), Mutex::default());
        Self { source, connected, instance_id, store, events, sending }
    }

    fn revisions(&self) -> HashMap<String, u64> {
        let projects = self.store.projects();
        projects.iter().map(|p| (p.snapshot.project.clone(), p.snapshot.revision)).collect()
    }

    fn watch_request(&self) -> WatchRequest {
        let held = |p: Arc<crate::store::Project>| {
            (p.snapshot.project.clone(), p.snapshot.checksum.clone())
        };
        let projects = self.store.projects();
        let keys = projects.iter().map(|p| &p.snapshot);
        WatchRequest {
            held_signatures: keys.map(|s| (s.project.clone(), signature_hash(s))).collect(),
            instance_id: self.instance_id.clone(),
            client_version: env!("CARGO_PKG_VERSION").into(),
            max_schema_version: SCHEMA_VERSION,
            held: projects.into_iter().map(held).collect(),
            held_revisions: self.revisions(),
            accepts_incomplete: true,
        }
    }

    /// Follows the upstream forever.
    pub async fn follow(self: Arc<Self>) {
        let mut backoff = Backoff::new(Duration::from_millis(500), Duration::from_secs(30));
        loop {
            let result = self.follow_once(&mut backoff).await;
            self.store.disconnected();
            if self.connected.swap(false, Ordering::Relaxed) {
                warn!("upstream connection lost, serving the last known state");
            }
            let delay = backoff.next_delay();
            if let Err(error) = result {
                warn!(retry_in_ms = delay.as_millis() as u64, "upstream: {error:#}");
            }
            sleep(delay).await;
        }
    }

    async fn follow_once(&self, backoff: &mut Backoff) -> Result<()> {
        let request = self.source.watch(self.watch_request());
        let mut stream = timeout(Duration::from_secs(15), request).await??;
        while let Some(message) = next(&mut stream).await? {
            if !self.connected.swap(true, Ordering::Relaxed) {
                info!("connected to upstream");
                backoff.reset();
            }
            match message {
                // A rejected snapshot is recorded by the store. The stream
                // goes on, because other projects are not affected.
                Message::Snapshot(snapshot) => {
                    let _ = self.store.install(snapshot, true);
                }
                // The parent does not know which projects exist.
                Message::SyncComplete(state) if state.incomplete && state.projects.is_empty() => {
                    self.store.uncertain();
                    self.store.set_ready();
                }
                Message::SyncComplete(complete) => {
                    if let Err(error) =
                        self.store.retain_from(&complete.projects, !complete.incomplete)
                    {
                        warn!("{error:#}");
                        self.store.set_error(error.to_string());
                    }
                }
                Message::Heartbeat(_) => {}
            }
        }
        Ok(())
    }

    /// Delivers buffered events and reports status periodically.
    pub async fn report(self: Arc<Self>) {
        loop {
            sleep(Duration::from_millis(4_000 + u64::from(rand::random::<u16>() % 2_000))).await;
            self.flush().await;
            let status = ReportStatusRequest {
                instance_id: self.instance_id.clone(),
                version: env!("CARGO_PKG_VERSION").into(),
                revisions: self.revisions(),
                last_error: self.store.last_error(),
            };
            let _ = timeout(Duration::from_secs(5), self.source.report_status(status)).await;
        }
    }

    /// Sends what is due: the oldest batch, and more as long as there is a backlog.
    pub async fn flush(&self) {
        self.send(false).await;
    }

    /// Sends everything, before the edge stops. Returns whether that worked.
    pub async fn drain(&self) -> bool {
        self.send(true).await;
        self.events.next_batch().is_none()
    }

    async fn send(&self, everything: bool) {
        let _sending = self.sending.lock().await;
        // Not for ever, also with a backlog: the status has to go out too.
        let most = if everything { usize::MAX } else { MAX_BATCHES };
        for _ in 0..most {
            let Some(batch) = self.events.next_batch() else { return };
            let more =
                match timeout(Duration::from_secs(10), self.source.report_events(batch)).await {
                    Ok(Ok(())) => self.events.confirm(),
                    // The upstream will never accept this batch.
                    Ok(Err(Error::Refused(reason))) => {
                        warn!(reason, "event batch rejected");
                        self.events.reject()
                    }
                    _ => return,
                };
            if !more && !everything {
                return;
            }
        }
    }

    /// Gets the first state from another replica while the upstream is down. An
    /// edge may have only a part of it, from its cache or from a peer, so it goes
    /// on until it has all: from the upstream, or from a peer that says so.
    /// Projects that the upstream no longer listed are not taken from a peer.
    pub async fn bootstrap_from(self: Arc<Self>, peers: Arc<dyn Peers>) {
        let mut delay = Duration::from_secs(2);
        loop {
            sleep(delay).await;
            if self.store.state().is_complete() {
                return;
            }
            for (address, peer) in peers.find().await {
                let before = self.store.projects().len();
                match self.copy_from(&*peer).await {
                    Ok(complete) => {
                        let copied = self.store.projects().len().saturating_sub(before);
                        if copied > 0 {
                            info!(address, projects = copied, "state copied from peer");
                        }
                        if complete {
                            return;
                        }
                    }
                    Err(error) => info!(address, "peer not usable: {error:#}"),
                }
            }
            // Without any flags it stays quick.
            if self.store.is_ready() {
                delay = (delay * 2).min(Duration::from_secs(30));
            }
        }
    }

    /// Returns whether the peer has the whole state.
    async fn copy_from(&self, peer: &dyn Source) -> Result<bool> {
        let request = peer.watch(self.watch_request());
        let mut stream = timeout(Duration::from_secs(5), request).await??;
        while let Some(message) = next(&mut stream).await? {
            match message {
                Message::Snapshot(snapshot) => {
                    let name = snapshot.project.clone();
                    if let Err(error) = self.store.install_missing(snapshot) {
                        warn!("peer sent an unusable snapshot of {name}: {error:#}");
                    }
                }
                Message::SyncComplete(state) => {
                    self.store.set_ready();
                    ensure!(self.store.is_ready(), "it has no usable flags");
                    return Ok(!state.incomplete);
                }
                Message::Heartbeat(_) => {}
            }
        }
        anyhow::bail!("peer closed the stream early")
    }
}

/// Next message; silence for three heartbeats means that the peer is gone.
async fn next(stream: &mut BoxStream<'static, source::Result<Message>>) -> Result<Option<Message>> {
    let message = timeout(HEARTBEAT * 3, stream.next()).await.context("upstream is silent")?;
    Ok(message.transpose()?)
}

#[cfg(test)]
pub mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;
    use biatec_proto::sync::SyncComplete;
    use tokio::time::Instant;

    use super::*;
    use crate::grpc::{Grpc, Replicas};
    use crate::relay::Relay;
    use crate::source::tests::Script;
    use crate::store::tests::{FLAGS, signed, signer, snapshot};
    use biatec_proto::sha256;
    use biatec_proto::sync::sync_service_server::SyncServiceServer;
    use biatec_proto::watch;
    use tokio::net::TcpListener;
    use tokio_stream::wrappers::TcpListenerStream;

    const KEY: &str = "edge-key";

    pub fn upstream(source: Arc<dyn Source>) -> Arc<Upstream> {
        let store = Arc::new(Store::empty());
        Arc::new(Upstream::new(source, "test".into(), store, Arc::default()))
    }

    fn grpc(address: &str, key: &str) -> Arc<Grpc> {
        Arc::new(Grpc::new(&format!("http://{address}"), None, key).unwrap())
    }

    /// An edge that serves others. Its own upstream has only these answers.
    async fn parent(store: Arc<Store>, upstream: Script) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let relay = Relay { store, upstream: Arc::new(upstream), key_hash: sha256(KEY) };
        let server = tonic::transport::Server::builder().add_service(SyncServiceServer::new(relay));
        tokio::spawn(server.serve_with_incoming(TcpListenerStream::new(listener)));
        address
    }

    async fn until(what: &str, check: impl Fn() -> bool) {
        for _ in 0..500 {
            if check() {
                return;
            }
            sleep(Duration::from_millis(10)).await;
        }
        panic!("timeout: {what}");
    }

    #[tokio::test]
    async fn an_edge_follows_another_one() {
        let store = Arc::new(Store::empty());
        store.install(snapshot("a", 1, FLAGS), false).unwrap();
        store.install(snapshot("b", 1, FLAGS), false).unwrap();
        store.retain(&["a".into(), "b".into()]).unwrap();
        let answers = [failed(), refused(), Ok(())];
        let script = Script { answers: Mutex::new(answers.into()), ..Default::default() };
        let child = upstream(grpc(&parent(store.clone(), script).await, KEY));
        tokio::spawn(child.clone().follow());
        until("first state", || child.store.is_ready()).await;
        assert_eq!(child.store.projects().len(), 2, "ready means that all projects are there");
        assert!(child.connected.load(Ordering::Relaxed));

        store.install(snapshot("a", 2, r#"{"flags":{}}"#), false).unwrap();
        until("a change", || child.store.project("a").unwrap().snapshot.revision == 2).await;
        // The content is the same again, but clients wait for the revision.
        store.install(snapshot("a", 4, r#"{"flags":{}}"#), false).unwrap();
        until("a reversal", || child.store.project("a").unwrap().snapshot.revision == 4).await;
        store.retain(&["a".into()]).unwrap();
        until("a removed project", || child.store.projects().len() == 1).await;

        // The parent lost its own upstream and may miss a new key.
        assert!(child.store.state().is_complete());
        store.disconnected();
        until("an uncertain parent", || !child.store.state().is_complete()).await;
        assert!(child.store.is_ready() && child.store.projects().len() == 1);
        store.retain(&["a".into()]).unwrap();
        until("a certain parent", || child.store.state().is_complete()).await;

        // A project without a usable state does not keep a deleted one alive.
        store.install(snapshot("c", 1, FLAGS), false).unwrap();
        store.install(snapshot("c", 2, "{"), false).unwrap_err();
        store.retain(&["a".into(), "c".into()]).unwrap();
        until("another project", || child.store.project("c").is_some()).await;
        store.retain(&["c".into()]).unwrap();
        until("a removed project", || child.store.project("a").is_none()).await;
        assert!(child.store.project("c").is_some() && !child.store.state().is_complete());

        // The control plane got a key. Nothing else in the snapshot has changed, but
        // those who check signatures need it.
        store.install(signed(snapshot("c", 1, FLAGS), &signer()), false).unwrap();
        until("signed", || !child.store.project("c").unwrap().snapshot.signature.is_empty()).await;

        // The parent cannot deliver the events, so they are kept.
        child.events.count("a", "f", None);
        child.flush().await;
        assert!(child.events.next_batch().is_some());
        // The answers of the control plane reach the child.
        child.flush().await;
        assert!(child.events.next_batch().is_none());
        assert_eq!(child.events.dropped.load(Ordering::Relaxed), 1);
        child.events.count("a", "f", None);
        child.flush().await;
        assert!(child.events.next_batch().is_none());
        assert_eq!(child.events.dropped.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn a_new_replica_copies_the_state_of_its_neighbour() {
        let store = Arc::new(Store::empty());
        let address = parent(store.clone(), Script::default()).await;
        let replica = upstream(Arc::new(Script::default()));
        let empty = replica.copy_from(&*grpc(&address, KEY)).await;
        assert!(empty.is_err(), "the neighbour is empty itself");
        store.install(snapshot("a", 3, FLAGS), false).unwrap();
        store.set_ready();
        store.retain(&["a".into()]).unwrap();
        assert!(replica.copy_from(&*grpc(&address, "wrong")).await.is_err());
        assert!(!replica.store.is_ready());
        replica.clone().bootstrap_from(Arc::new(Replicas::new(address, KEY.into()))).await;
        assert_eq!(replica.store.project("a").unwrap().snapshot.revision, 3);
    }

    fn failed() -> source::Result<()> {
        Err(Error::Failed("no".into()))
    }

    fn refused() -> source::Result<()> {
        Err(Error::Refused("never".into()))
    }

    fn complete(projects: &[&str]) -> Message {
        let projects = projects.iter().map(|p| (*p).into()).collect();
        Message::SyncComplete(SyncComplete { projects, incomplete: false })
    }

    #[tokio::test(start_paused = true)]
    async fn an_outage_of_the_upstream_does_not_change_the_flags() {
        let first = vec![Message::Snapshot(snapshot("a", 1, FLAGS)), complete(&["a"])];
        let second = vec![Message::Snapshot(snapshot("a", 2, FLAGS)), complete(&["a"])];
        let watches = [Ok(first), Err(Error::Failed("down".into())), Ok(second)];
        let script = Arc::new(Script { watches: Mutex::new(watches.into()), ..Default::default() });
        let edge = upstream(script.clone());
        let revision = || edge.store.project("a").map(|p| p.snapshot.revision);
        tokio::spawn(edge.clone().follow());
        sleep(HEARTBEAT * 3 - Duration::from_secs(1)).await;
        assert!(edge.connected.load(Ordering::Relaxed) && edge.store.state().is_complete());
        // The connection is still open, but nothing comes any more.
        sleep(Duration::from_millis(1_100)).await;
        assert!(!edge.connected.load(Ordering::Relaxed) && !edge.store.state().is_complete());
        assert_eq!((revision(), edge.store.is_ready()), (Some(1), true));
        // It tries again soon, also when the first attempt fails.
        sleep(Duration::from_secs(3)).await;
        assert_eq!(revision(), Some(2));
        assert!(edge.connected.load(Ordering::Relaxed) && edge.store.state().is_complete());
        // From now on, nobody even answers.
        sleep(Duration::from_secs(300)).await;
        assert!(!edge.connected.load(Ordering::Relaxed));
        assert_eq!((revision(), edge.store.is_ready()), (Some(2), true));
    }

    #[tokio::test(start_paused = true)]
    async fn events_are_sent_again_until_there_is_an_answer() {
        let script = Arc::new(Script::default());
        let edge = upstream(script.clone());
        edge.events.count("a", "f", None);
        let answer = |answer| script.answers.lock().unwrap().push_back(answer);
        // Without any answer it gives up after a while.
        edge.flush().await;
        answer(failed());
        edge.flush().await;
        answer(Ok(()));
        edge.flush().await;
        let sent = std::mem::take(&mut *script.events.lock().unwrap());
        // With the same id, so that the control plane can tell that it has them.
        assert!(sent.len() == 3 && sent.iter().all(|batch| *batch == sent[0]));
        assert!(edge.events.next_batch().is_none());
        assert_eq!(edge.events.dropped.load(Ordering::Relaxed), 0);
        // One that is refused for good does not hold up the others.
        edge.events.count("a", "f", None);
        answer(refused());
        edge.flush().await;
        assert!(edge.events.next_batch().is_none());
        assert_eq!(edge.events.dropped.load(Ordering::Relaxed), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_stopping_edge_sends_more_than_the_pending_batch() {
        let script = Arc::new(Script::default());
        let edge = upstream(script.clone());
        let answer = |answer| script.answers.lock().unwrap().push_back(answer);
        edge.events.request("a");
        answer(failed());
        edge.flush().await;
        edge.events.request("a");
        answer(Ok(()));
        answer(Ok(()));
        assert!(edge.drain().await);
        let sent = script.events.lock().unwrap();
        assert_eq!(sent.len(), 3);
        assert!(sent[0] == sent[1] && sent[1].batch_id != sent[2].batch_id);
        assert!(edge.events.next_batch().is_none());
    }

    struct Neighbours(Vec<Arc<Script>>);

    #[async_trait]
    impl Peers for Neighbours {
        async fn find(&self) -> Vec<(String, Arc<dyn Source>)> {
            self.0.iter().map(|peer| ("peer".into(), peer.clone() as _)).collect()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_neighbour_that_does_not_answer_is_left_out() {
        let good = vec![Message::Snapshot(snapshot("a", 3, FLAGS)), complete(&["a"])];
        let watches = Mutex::new([Ok(good)].into());
        let good = Arc::new(Script { watches, ..Default::default() });
        let replica = upstream(Arc::new(Script::default()));
        let start = Instant::now();
        replica.clone().bootstrap_from(Arc::new(Neighbours(vec![Arc::default(), good]))).await;
        assert_eq!(start.elapsed().as_secs(), 7, "2 before the start and 5 for the silent one");
        assert_eq!(replica.store.project("a").unwrap().snapshot.revision, 3);
        assert!(replica.store.is_ready());
    }

    /// A peer that has these projects and says that this is all.
    fn neighbour(projects: &[&str]) -> Arc<Neighbours> {
        let mut answer: Vec<_> =
            projects.iter().map(|p| Message::Snapshot(snapshot(p, 1, FLAGS))).collect();
        answer.push(complete(projects));
        let watches = Mutex::new([Ok(answer)].into());
        Neighbours(vec![Arc::new(Script { watches, ..Default::default() })]).into()
    }

    #[tokio::test(start_paused = true)]
    async fn a_peer_does_not_bring_back_what_the_upstream_no_longer_listed() {
        let replica = upstream(Arc::new(Script::default()));
        replica.store.install(snapshot("a", 1, FLAGS), false).unwrap();
        // One project of the list is refused, so the state is not complete.
        replica.store.install(snapshot("b", 1, "{"), false).unwrap_err();
        replica.store.retain(&["a".into(), "b".into()]).unwrap();
        replica.store.disconnected();
        replica.clone().bootstrap_from(neighbour(&["a", "b", "removed"])).await;
        assert!(replica.store.project("b").is_some());
        assert!(replica.store.project("removed").is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_replica_gets_refused_projects_from_its_peers() {
        let replica = upstream(Arc::new(Script::default()));
        replica.store.install(snapshot("a", 1, "{"), false).unwrap_err();
        replica.store.retain(&["a".into()]).unwrap();
        assert!(!replica.store.is_ready());
        replica.clone().bootstrap_from(neighbour(&["a"])).await;
        assert!(replica.store.is_ready() && replica.store.project("a").is_some());
    }

    /// A cache can give a part of the projects. The edge then serves them, and
    /// still asks its peers for the rest.
    #[tokio::test(start_paused = true)]
    async fn a_replica_with_a_part_of_the_state_asks_until_a_peer_has_all() {
        let part = vec![Message::SyncComplete(SyncComplete { projects: vec![], incomplete: true })];
        let all = vec![Message::Snapshot(snapshot("b", 1, FLAGS)), complete(&["a", "b"])];
        let watches = Mutex::new([Ok(part), Ok(all)].into());
        let peer = Arc::new(Script { watches, ..Default::default() });
        let replica = upstream(Arc::new(Script::default()));
        replica.store.install_missing(snapshot("a", 1, FLAGS)).unwrap();
        replica.store.set_ready();
        assert!(replica.store.is_ready());
        let start = Instant::now();
        replica.clone().bootstrap_from(Arc::new(Neighbours(vec![peer]))).await;
        assert_eq!(start.elapsed().as_secs(), 6, "2, and twice as long after the first one");
        assert!(replica.store.project("b").is_some());
    }

    #[tokio::test]
    async fn only_clients_that_understand_it_hear_of_an_unknown_state() {
        for (accepts_incomplete, expected) in [(true, vec![true, false]), (false, vec![false])] {
            let known = Arc::new(AtomicBool::new(false));
            let (changes, receiver) = tokio::sync::watch::channel(0);
            let state = known.clone();
            let current = move || {
                let projects = state.load(Ordering::Relaxed).then(|| ["a".into()].into());
                let snapshots = vec![snapshot("a", 1, FLAGS).into()];
                // Not even a sender that says so is complete without a list.
                std::future::ready(Ok(watch::Current { snapshots, projects, complete: true }))
            };
            let request =
                WatchRequest { accepts_incomplete, max_schema_version: 1, ..Default::default() };
            let mut stream = watch::serve(request, receiver, current);
            let mut next = async || stream.next().await.unwrap().unwrap().message.unwrap();
            assert!(matches!(next().await, Message::Snapshot(_)));
            let mut incomplete = vec![];
            for _ in &expected {
                if incomplete.len() + 1 == expected.len() {
                    known.store(true, Ordering::Relaxed);
                    changes.send_replace(1);
                }
                match next().await {
                    Message::SyncComplete(state) => incomplete.push(state.incomplete),
                    other => panic!("{other:?}"),
                }
            }
            assert_eq!(incomplete, expected);
        }
    }
}
