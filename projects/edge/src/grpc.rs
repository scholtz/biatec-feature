//! Connections to the control plane, a parent edge or a peer.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use biatec_proto::MAX_MESSAGE_BYTES;
use biatec_proto::sync::sync_service_client::SyncServiceClient;
use biatec_proto::sync::watch_response::Message;
use biatec_proto::sync::{ReportEventsRequest, ReportStatusRequest, WatchRequest, WatchResponse};
use futures::StreamExt;
use futures::stream::BoxStream;
use tonic::codec::CompressionEncoding;
use tonic::metadata::{Ascii, MetadataValue};
use tonic::service::interceptor::InterceptedService;
use tonic::transport::{Certificate, Channel, ClientTlsConfig, Endpoint};
use tonic::{Code, Request, Status};

use crate::source::{Error, Peers, Result, Source};

#[derive(Clone)]
struct EdgeKey(MetadataValue<Ascii>);

impl tonic::service::Interceptor for EdgeKey {
    fn call(&mut self, mut request: Request<()>) -> std::result::Result<Request<()>, Status> {
        request.metadata_mut().insert("authorization", self.0.clone());
        Ok(request)
    }
}

pub struct Grpc {
    client: SyncServiceClient<InterceptedService<Channel, EdgeKey>>,
}

impl Grpc {
    /// Connects on first use.
    pub fn new(url: &str, ca: Option<&str>, key: &str) -> anyhow::Result<Self> {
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
        let client = SyncServiceClient::with_interceptor(endpoint.connect_lazy(), EdgeKey(value))
            .accept_compressed(CompressionEncoding::Gzip)
            .max_decoding_message_size(MAX_MESSAGE_BYTES);
        Ok(Self { client })
    }
}

impl From<Status> for Error {
    fn from(status: Status) -> Self {
        match status.code() {
            Code::InvalidArgument | Code::OutOfRange => Self::Refused(status.to_string()),
            _ => Self::Failed(status.to_string()),
        }
    }
}

/// For those who watch or report to this edge.
impl From<Error> for Status {
    fn from(error: Error) -> Self {
        match error {
            Error::Refused(reason) => Self::invalid_argument(reason),
            Error::Failed(reason) => Self::unavailable(reason),
        }
    }
}

#[async_trait]
impl Source for Grpc {
    async fn watch(&self, request: WatchRequest) -> Result<BoxStream<'static, Result<Message>>> {
        let stream = self.client.clone().watch(request).await?.into_inner();
        // A message that this version does not know still shows that the sender is there.
        let known = |m: WatchResponse| m.message.unwrap_or(Message::Heartbeat(Default::default()));
        Ok(stream.map(move |message| Ok(known(message?))).boxed())
    }

    async fn report_events(&self, batch: ReportEventsRequest) -> Result<()> {
        self.client.clone().report_events(batch).await?;
        Ok(())
    }

    async fn report_status(&self, status: ReportStatusRequest) -> Result<()> {
        self.client.clone().report_status(status).await?;
        Ok(())
    }
}

/// All addresses of a name with its port, such as a headless service of Kubernetes.
pub struct Replicas {
    name: String,
    key: String,
}

impl Replicas {
    pub fn new(name: String, key: String) -> Self {
        Self { name, key }
    }
}

#[async_trait]
impl Peers for Replicas {
    async fn find(&self) -> Vec<(String, Arc<dyn Source>)> {
        // The name may not exist before the first replica is ready.
        let Ok(addresses) = tokio::net::lookup_host(&self.name).await else { return vec![] };
        let source = |address: SocketAddr| {
            let source = Grpc::new(&format!("http://{address}"), None, &self.key).ok()?;
            Some((address.to_string(), Arc::new(source) as Arc<dyn Source>))
        };
        addresses.filter_map(source).collect()
    }
}
