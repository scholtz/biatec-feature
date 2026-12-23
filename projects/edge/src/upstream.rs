//! Connection to the control plane (or a parent edge) and peer bootstrap.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result};
use biatec_proto::backoff::Backoff;
use biatec_proto::sync::sync_service_client::SyncServiceClient;
use biatec_proto::sync::watch_response::Message;
use biatec_proto::sync::{ReportStatusRequest, WatchRequest, WatchResponse};
use biatec_proto::watch::HEARTBEAT;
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
    instance_id: String,
    store: Arc<Store>,
    events: Arc<Events>,
}

impl Upstream {
    pub fn new(config: &Config, store: Arc<Store>, events: Arc<Events>) -> Result<Self> {
        Ok(Self {
            client: client(&config.upstream_url, config.upstream_ca.as_deref(), &config.edge_key)?,
            connected: AtomicBool::new(false),
            instance_id: config.instance_id.clone(),
            store,
            events,
        })
    }

    fn watch_request(&self) -> WatchRequest {
        let held = |p: Arc<crate::store::Project>| {
            (p.snapshot.project.clone(), p.snapshot.checksum.clone())
        };
        WatchRequest {
            instance_id: self.instance_id.clone(),
            client_version: env!("CARGO_PKG_VERSION").into(),
            max_schema_version: SCHEMA_VERSION,
            held: self.store.projects().into_iter().map(held).collect(),
        }
    }

    /// Follows the upstream forever.
    pub async fn follow(self: Arc<Self>) {
        let mut backoff = Backoff::new(Duration::from_millis(500), Duration::from_secs(30));
        loop {
            let result = self.follow_once(&mut backoff).await;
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
                backoff.reset();
            }
            match message {
                // A rejected snapshot is recorded by the store. The stream
                // goes on, because other projects are not affected.
                Message::Snapshot(snapshot) => {
                    let _ = self.store.install(snapshot, true);
                }
                Message::SyncComplete(complete) => {
                    if let Err(error) = self.store.retain(&complete.projects) {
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
                revisions: self
                    .store
                    .projects()
                    .iter()
                    .map(|p| (p.snapshot.project.clone(), p.snapshot.revision))
                    .collect(),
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
                Ok(Err(status)) if status.code() == tonic::Code::InvalidArgument => {
                    warn!(%status, "event batch rejected");
                    self.events.dropped.fetch_add(1, Ordering::Relaxed);
                    self.events.confirm();
                }
                _ => return,
            }
        }
    }

    /// Gets the first state from another replica while the upstream is down.
    pub async fn bootstrap_from_peers(self: Arc<Self>, peers: String, key: String) {
        loop {
            sleep(Duration::from_secs(2)).await;
            if self.store.is_ready() {
                return;
            }
            let Ok(addresses) = tokio::net::lookup_host(&peers).await else { continue };
            for address in addresses {
                match self.copy_from(&format!("http://{address}"), &key).await {
                    Ok(()) => {
                        info!(%address, "state copied from peer");
                        return;
                    }
                    Err(error) => info!(%address, "peer not usable: {error:#}"),
                }
            }
        }
    }

    async fn copy_from(&self, url: &str, key: &str) -> Result<()> {
        let mut client = client(url, None, key)?;
        let request = client.watch(self.watch_request());
        let mut stream = timeout(Duration::from_secs(5), request).await??.into_inner();
        while let Some(message) = next(&mut stream).await? {
            match message {
                Message::Snapshot(snapshot) => {
                    // The upstream may have answered in the meantime. Its state
                    // is at least as recent.
                    if self.store.project(&snapshot.project).is_none() {
                        self.store.install(snapshot, true)?;
                    }
                }
                Message::SyncComplete(_) => return Ok(()),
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
