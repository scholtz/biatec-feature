//! Connection to the control plane (or a parent edge) and peer bootstrap.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use biatec_proto::backoff::Backoff;
use biatec_proto::sync::sync_service_client::SyncServiceClient;
use biatec_proto::sync::watch_response::Message;
use biatec_proto::sync::{ReportStatusRequest, WatchRequest, WatchResponse};
use biatec_proto::watch::{HEARTBEAT, signature_hash};
use biatec_proto::{MAX_MESSAGE_BYTES, SCHEMA_VERSION};
use tokio::time::{sleep, timeout};
use tonic::codec::CompressionEncoding;
use tonic::metadata::{Ascii, MetadataValue};
use tonic::service::interceptor::InterceptedService;
use tonic::transport::{Certificate, Channel, ClientTlsConfig, Endpoint};
use tonic::{Request, Status, Streaming};
use tracing::{info, warn};

use crate::config::Config;
use crate::events::Events;
use crate::store::Store;

#[derive(Clone)]
pub struct EdgeKey(MetadataValue<Ascii>);

impl tonic::service::Interceptor for EdgeKey {
    fn call(&mut self, mut request: Request<()>) -> Result<Request<()>, Status> {
        request.metadata_mut().insert("authorization", self.0.clone());
        Ok(request)
    }
}

pub type Client = SyncServiceClient<InterceptedService<Channel, EdgeKey>>;

/// Creates a client that connects on first use.
pub fn client(url: &str, ca: Option<&str>, key: &str) -> Result<Client> {
    let mut endpoint = Endpoint::from_shared(url.to_owned())?
        .connect_timeout(Duration::from_secs(5))
        .http2_keep_alive_interval(Duration::from_secs(20))
        .keep_alive_timeout(Duration::from_secs(10))
        .keep_alive_while_idle(true);
    if url.starts_with("https://") {
        let mut tls = ClientTlsConfig::new().with_native_roots();
        if let Some(ca) = ca {
            tls = tls.ca_certificate(Certificate::from_pem(ca));
        }
        endpoint = endpoint.tls_config(tls)?;
    }
    let mut value: MetadataValue<Ascii> = format!("Bearer {key}").parse()?;
    value.set_sensitive(true);
    Ok(SyncServiceClient::with_interceptor(endpoint.connect_lazy(), EdgeKey(value))
        .accept_compressed(CompressionEncoding::Gzip)
        .max_decoding_message_size(MAX_MESSAGE_BYTES))
}

pub struct Upstream {
    pub client: Client,
    pub connected: AtomicBool,
    /// The first state after a connection is on its way.
    receiving: AtomicBool,
    instance_id: String,
    store: Arc<Store>,
    events: Arc<Events>,
}

impl Upstream {
    pub fn new(config: &Config, store: Arc<Store>, events: Arc<Events>) -> Result<Self> {
        Ok(Self {
            client: client(&config.upstream_url, config.upstream_ca.as_deref(), &config.edge_key)?,
            connected: AtomicBool::new(false),
            receiving: AtomicBool::new(false),
            instance_id: config.instance_id.clone(),
            store,
            events,
        })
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
            self.receiving.store(false, Ordering::Relaxed);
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
        let mut client = self.client.clone();
        let request = client.watch(self.watch_request());
        let mut stream = timeout(Duration::from_secs(15), request).await??.into_inner();
        while let Some(message) = next(&mut stream).await? {
            if !self.connected.swap(true, Ordering::Relaxed) {
                info!("connected to upstream");
                self.receiving.store(true, Ordering::Relaxed);
                backoff.reset();
            }
            if matches!(message, Message::SyncComplete(_)) {
                self.receiving.store(false, Ordering::Relaxed);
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
                    if self.store.has_everything() {
                        self.store.set_ready();
                    }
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
            let mut client = self.client.clone();
            let _ = timeout(Duration::from_secs(5), client.report_status(status)).await;
        }
    }

    pub async fn flush(&self) {
        while let Some(batch) = self.events.next_batch() {
            let mut client = self.client.clone();
            match timeout(Duration::from_secs(10), client.report_events(batch)).await {
                Ok(Ok(_)) => self.events.confirm(),
                // The upstream will never accept this batch.
                Ok(Err(status))
                    if [tonic::Code::InvalidArgument, tonic::Code::OutOfRange]
                        .contains(&status.code()) =>
                {
                    warn!(%status, "event batch rejected");
                    self.events.dropped.fetch_add(1, Ordering::Relaxed);
                    self.events.confirm();
                }
                _ => return,
            }
        }
    }

    /// Gets from other replicas what this edge lacks: the first state while the
    /// upstream is down, and projects that it had to refuse. Never returns.
    pub async fn follow_peers(self: Arc<Self>, peers: String, key: String) {
        let mut changes = self.store.changes();
        loop {
            self.ask_peers(&peers, &key).await;
            if changes.changed().await.is_err() {
                return;
            }
        }
    }

    async fn ask_peers(&self, peers: &str, key: &str) {
        let mut backoff = Backoff::new(Duration::from_secs(2), Duration::from_secs(30));
        let mut lookups = 0;
        while self.store.needs_peers() {
            // Edges without a first state wait only for a moment.
            let ready = self.store.is_ready();
            sleep(if ready { backoff.next_delay() } else { Duration::from_secs(2) }).await;
            if !self.store.needs_peers() {
                return;
            }
            let addresses = match tokio::net::lookup_host(peers).await {
                Ok(addresses) => addresses.collect(),
                // There is no address as long as no replica is ready, but the name
                // service can also have a problem of its own.
                Err(error) => {
                    info!(peers, %error, "no address of a peer");
                    lookups += 1;
                    if lookups < 5 {
                        continue;
                    }
                    vec![]
                }
            };
            let mut copied = false;
            for address in addresses {
                match self.copy_from(&format!("http://{address}"), key).await {
                    Ok(complete) => {
                        info!(%address, "state copied from peer");
                        copied = true;
                        if complete && self.store.has_everything() {
                            break;
                        }
                    }
                    Err(error) => info!(%address, "peer not usable: {error:#}"),
                }
            }
            // Everybody was asked, and what this edge has is better than nothing. But an
            // upstream that is still sending says itself when it has finished, and one
            // that was cut off may have had much more.
            let partial = self.store.incomplete_disk.load(Ordering::Relaxed)
                || (self.store.state().had_list() && !self.store.has_everything());
            if (copied || partial) && !self.receiving.load(Ordering::Relaxed) {
                self.store.set_ready();
            }
        }
    }

    /// Says whether the other one was sure to have all projects.
    async fn copy_from(&self, url: &str, key: &str) -> Result<bool> {
        let mut client = client(url, None, key)?;
        let request = client.watch(self.watch_request());
        let mut stream = timeout(Duration::from_secs(5), request).await??.into_inner();
        while let Some(message) = next(&mut stream).await? {
            match message {
                Message::Snapshot(snapshot) => {
                    let name = snapshot.project.clone();
                    if let Err(error) = self.store.install_missing(snapshot) {
                        warn!("peer sent an unusable snapshot of {name}: {error:#}");
                    }
                }
                Message::SyncComplete(state) => {
                    ensure!(!self.store.projects().is_empty(), "it has no usable flags");
                    return Ok(!state.incomplete);
                }
                Message::Heartbeat(_) => {}
            }
        }
        anyhow::bail!("peer closed the stream early")
    }
}

/// Next message; silence for three heartbeats means that the peer is gone.
async fn next(stream: &mut Streaming<WatchResponse>) -> Result<Option<Message>> {
    let message =
        timeout(HEARTBEAT * 3, stream.message()).await.context("upstream is silent")??;
    Ok(message.map(|m| m.message.unwrap_or(Message::Heartbeat(Default::default()))))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::relay::Relay;
    use crate::store::tests::{FLAGS, signed, signer, snapshot, trusting};
    use biatec_proto::sha256;
    use biatec_proto::sync::sync_service_server::SyncServiceServer;
    use biatec_proto::watch;
    use tokio::net::TcpListener;
    use tokio_stream::wrappers::TcpListenerStream;

    const KEY: &str = "edge-key";

    pub fn upstream(address: &str, key: &str) -> Arc<Upstream> {
        let any = "127.0.0.1:0".parse().unwrap();
        let config = Config {
            upstream_url: format!("http://{address}"),
            upstream_ca: None,
            edge_key: key.into(),
            trusted_keys: Default::default(),
            environment: None,
            instance_id: "test".into(),
            data_dir: None,
            peers: None,
            http_addr: any,
            internal_addr: any,
            sync_addr: any,
            flagd_addr: None,
            flagd_require_key: false,
            cors_origins: vec![],
            rate_limit: 0,
            streams: 0,
            context_values: Default::default(),
        };
        let store = Arc::new(Store::open(None));
        Arc::new(Upstream::new(&config, store, Arc::default()).unwrap())
    }

    /// An edge that serves others, without an upstream of its own.
    async fn parent(store: Arc<Store>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let nowhere = client("http://127.0.0.1:1", None, KEY).unwrap();
        let relay = Relay { store, upstream: nowhere, key_hash: sha256(KEY) };
        let server = tonic::transport::Server::builder().add_service(SyncServiceServer::new(relay));
        tokio::spawn(server.serve_with_incoming(TcpListenerStream::new(listener)));
        address
    }

    async fn until(what: &str, check: impl Fn() -> bool) {
        for _ in 0..1500 {
            if check() {
                return;
            }
            sleep(Duration::from_millis(10)).await;
        }
        panic!("timeout: {what}");
    }

    #[tokio::test]
    async fn an_edge_follows_another_one() {
        let store = Arc::new(Store::open(None));
        store.install(snapshot("a", 1, FLAGS), false).unwrap();
        store.install(snapshot("b", 1, FLAGS), false).unwrap();
        store.retain(&["a".into(), "b".into()]).unwrap();
        let child = upstream(&parent(store.clone()).await, KEY);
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
    }

    #[tokio::test]
    async fn a_new_replica_copies_the_state_of_its_neighbour() {
        let store = Arc::new(Store::open(None));
        let address = parent(store.clone()).await;
        let replica = upstream("127.0.0.1:1", KEY);
        let url = format!("http://{address}");
        assert!(replica.copy_from(&url, KEY).await.is_err(), "the neighbour is empty itself");
        store.install(snapshot("a", 3, FLAGS), false).unwrap();
        store.set_ready();
        assert!(replica.copy_from(&url, "wrong").await.is_err());
        assert!(!replica.store.is_ready());
        replica.ask_peers(&address, KEY).await;
        assert_eq!(replica.store.project("a").unwrap().snapshot.revision, 3);
    }

    /// The control plane is down, and a restarted replica cannot use one of its files.
    #[tokio::test]
    async fn a_neighbour_fills_what_the_disk_lacks() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let before = trusting(&signer(), Some(dir.clone()));
        before.install(signed(snapshot("web", 1, FLAGS), &signer()), true).unwrap();
        Store::open(Some(dir.clone())).install(snapshot("shop", 1, FLAGS), true).unwrap();
        let mut replica = upstream("127.0.0.1:1", KEY);
        let store = Arc::new(trusting(&signer(), Some(dir.clone())));
        Arc::get_mut(&mut replica).unwrap().store = store.clone();
        assert!(!store.is_ready() && store.needs_peers() && store.last_error().contains("refused"));

        // The parent does not know which projects exist, and lacks this one too. That
        // alone is no reason to answer without having asked the neighbours.
        let lost = Arc::new(Store::open(None));
        lost.install(signed(snapshot("web", 1, FLAGS), &signer()), false).unwrap();
        lost.set_ready();
        let mut child = upstream(&parent(lost).await, KEY);
        let copy = Arc::new(trusting(&signer(), Some(dir.clone())));
        Arc::get_mut(&mut child).unwrap().store = copy.clone();
        let following = tokio::spawn(child.clone().follow());
        until("connected", || child.connected.load(Ordering::Relaxed)).await;
        until("the state", || !child.receiving.load(Ordering::Relaxed)).await;
        assert!(!copy.is_ready());
        let asking = child.clone().follow_peers("127.0.0.1:1".into(), KEY.into());
        let asking = tokio::spawn(asking);
        until("ready after all neighbours failed", || copy.is_ready()).await;
        assert!(copy.needs_peers(), "it goes on asking");
        asking.abort();
        following.abort();

        // A new edge refuses what the upstream has, and the neighbour is better.
        let fresh = upstream("127.0.0.1:1", KEY);
        fresh.store.install(snapshot("web", 1, FLAGS), false).unwrap();
        fresh.store.install(snapshot("shop", 3, "{"), false).unwrap_err();
        let cut_off = timeout(Duration::from_secs(3), fresh.ask_peers("127.0.0.1:1", KEY)).await;
        assert!(cut_off.is_err() && !fresh.store.is_ready(), "there may be more projects");
        fresh.store.retain(&["shop".into(), "web".into()]).unwrap();
        assert!(!fresh.store.is_ready() && fresh.store.needs_peers());
        let good = Arc::new(Store::open(None));
        good.install(snapshot("shop", 2, FLAGS), false).unwrap();
        good.set_ready();
        let address = parent(good.clone()).await;
        let asking = tokio::spawn(fresh.clone().follow_peers(address, KEY.into()));
        until("ready", || fresh.store.is_ready()).await;
        assert!(fresh.store.is_ready() && fresh.store.project("shop").is_some());
        assert!(fresh.store.last_error().contains("shop@3"), "the upstream is still wrong");
        // The same with a project that is new long after the start.
        until("nothing to ask", || !fresh.store.needs_peers()).await;
        good.install(snapshot("new", 1, FLAGS), false).unwrap();
        fresh.store.install(snapshot("new", 2, "{"), false).unwrap_err();
        fresh.store.retain(&["shop".into(), "web".into(), "new".into()]).unwrap();
        until("the new project", || fresh.store.project("new").is_some()).await;
        asking.abort();

        // The upstream delivered the project and was gone before it had finished.
        let mut cut_off = upstream("127.0.0.1:1", KEY);
        let copy = Arc::new(trusting(&signer(), Some(dir.clone())));
        Arc::get_mut(&mut cut_off).unwrap().store = copy.clone();
        copy.install(signed(snapshot("shop", 1, FLAGS), &signer()), false).unwrap();
        assert!(!copy.is_ready() && copy.has_everything());
        cut_off.ask_peers("127.0.0.1:1", KEY).await;
        assert!(copy.is_ready());

        // The first neighbour lacks the project as well.
        let poor = Arc::new(Store::open(None));
        poor.install(signed(snapshot("web", 2, FLAGS), &signer()), false).unwrap();
        poor.set_ready();
        let poor = parent(poor).await;
        replica.copy_from(&format!("http://{poor}"), KEY).await.unwrap();
        assert!(store.needs_peers());
        // The upstream has the project, but cannot deliver it.
        store.retain(&["shop".into(), "web".into()]).unwrap();
        assert!(store.needs_peers() && !store.last_error().is_empty());

        let neighbour = Arc::new(Store::open(None));
        for name in ["shop", "web"] {
            neighbour.install(signed(snapshot(name, 2, FLAGS), &signer()), false).unwrap();
        }
        neighbour.set_ready();
        replica.ask_peers(&parent(neighbour).await, KEY).await;
        assert_eq!(store.project("shop").unwrap().snapshot.revision, 2);
        assert_eq!(store.project("web").unwrap().snapshot.revision, 1);
        assert_eq!(store.last_error(), "");
        assert!(store.is_ready() && !store.needs_peers());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn only_clients_that_understand_it_hear_of_an_unknown_state() {
        use futures::StreamExt;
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
