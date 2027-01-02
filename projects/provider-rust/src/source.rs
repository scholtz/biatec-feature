//! The sync stream of flagd, which the edge offers to in-process providers.

use std::sync::Arc;
use std::time::Duration;

use prost_types::value::Kind;
use serde_json::{Map, Value};
use tonic::metadata::{Ascii, MetadataValue};
use tonic::transport::{Certificate, ClientTlsConfig, Endpoint};
use tonic::{Code, Request};

use crate::options::{Options, Tls, trim};

mod proto {
    #![allow(clippy::all, missing_docs)]
    include!(concat!(env!("OUT_DIR"), "/client/flagd.sync.v1.rs"));
}

/// The flags of a large project; the default of 4 MiB would let it fail for good.
const MAX_MESSAGE: usize = 128 * 1024 * 1024;
/// A stream that lasted this long was working: the next failure starts again with the short pause.
const STABLE: Duration = Duration::from_secs(10);

/// All flags of a project, in the format of flagd, and what the edge adds to every evaluation.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub flags: String,
    pub context: Option<Map<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// The edge answered and said no: the key is not valid, or the project is not known.
    /// Otherwise it could not be reached, and a saved copy may be used.
    pub refused: bool,
    /// Nothing will ever make it work, such as settings that cannot be used. The provider is
    /// then fatal.
    pub fatal: bool,
    pub message: String,
}

/// What a [`FlagSource`] tells the provider.
pub trait SourceListener: Send + Sync {
    fn snapshot(&self, snapshot: Snapshot);
    fn failure(&self, failure: Failure);
}

/// Stops the source when it is dropped.
pub struct Watch(Option<Box<dyn FnOnce() + Send>>);

impl Watch {
    pub fn new(stop: impl FnOnce() + Send + 'static) -> Self {
        Self(Some(Box::new(stop)))
    }

    /// For a source with nothing to stop.
    pub fn none() -> Self {
        Self(None)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(stop) = self.0.take() {
            stop();
        }
    }
}

/// Where the flags come from. The provider takes this, so a test can pass its own.
pub trait FlagSource: Send + Sync {
    /// Delivers snapshots and failures until the answer is dropped. It is called within a
    /// Tokio runtime.
    fn watch(&self, listener: Arc<dyn SourceListener>) -> Watch;
}

/// The source that reads the edge over gRPC.
pub struct GrpcSource {
    address: String,
    key: String,
    project: Option<String>,
    tls: Option<Tls>,
    backoff: Duration,
    max_backoff: Duration,
}

struct Settings {
    endpoint: Endpoint,
    authorization: MetadataValue<Ascii>,
    selector: Option<MetadataValue<Ascii>>,
}

impl GrpcSource {
    pub fn new(options: &Options) -> Self {
        Self {
            address: options.address.clone(),
            key: options.key.clone(),
            project: options.project.clone(),
            tls: options.tls.clone(),
            backoff: options.backoff,
            max_backoff: options.max_backoff,
        }
    }

    fn settings(&self) -> Result<Settings, String> {
        let scheme = if self.tls.is_some() { "https" } else { "http" };
        let mut endpoint = Endpoint::from_shared(format!("{scheme}://{}", self.address))
            .map_err(|_| "the address is not host:port".to_owned())?
            .http2_keep_alive_interval(Duration::from_secs(30))
            .keep_alive_while_idle(true)
            .connect_timeout(Duration::from_secs(20));
        if let Some(tls) = &self.tls {
            let config = match tls {
                Tls::System => ClientTlsConfig::new().with_native_roots(),
                Tls::Roots(pem) => {
                    ClientTlsConfig::new().ca_certificate(Certificate::from_pem(pem))
                }
            };
            endpoint = endpoint
                .tls_config(config)
                .map_err(|e| format!("the certificates cannot be used: {}", chain(&e)))?;
        }
        // A key from a file often ends with a line break, which a header cannot hold.
        let mut authorization: MetadataValue<Ascii> = format!("Bearer {}", trim(&self.key))
            .parse()
            .map_err(|_| "the key cannot be a header value".to_owned())?;
        authorization.set_sensitive(true);
        let selector = match &self.project {
            Some(project) if !project.is_empty() => Some(
                format!("flagSetId={project}")
                    .parse()
                    .map_err(|_| "the project cannot be a header value".to_owned())?,
            ),
            _ => None,
        };
        Ok(Settings { endpoint, authorization, selector })
    }
}

/// An error with its causes: the first one alone often says nothing.
fn chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(next) = cause {
        text = format!("{text}: {next}");
        cause = next.source();
    }
    text
}

fn failure_of(status: &tonic::Status) -> Failure {
    let refused = matches!(
        status.code(),
        Code::Unauthenticated | Code::PermissionDenied | Code::NotFound | Code::InvalidArgument
    );
    let message = match status.message() {
        "" => status.code().to_string(),
        message => message.to_owned(),
    };
    Failure { refused, fatal: false, message }
}

fn unreachable(message: impl Into<String>) -> Failure {
    Failure { refused: false, fatal: false, message: message.into() }
}

/// One stream, until it fails.
async fn stream(settings: &Settings, listener: &dyn SourceListener) -> Failure {
    let channel = match settings.endpoint.connect().await {
        Ok(channel) => channel,
        Err(e) => return unreachable(chain(&e)),
    };
    let mut client = proto::flag_sync_service_client::FlagSyncServiceClient::new(channel)
        .max_decoding_message_size(MAX_MESSAGE);
    let mut request = Request::new(proto::SyncFlagsRequest::default());
    request.metadata_mut().insert("authorization", settings.authorization.clone());
    if let Some(selector) = &settings.selector {
        request.metadata_mut().insert("flagd-selector", selector.clone());
    }
    let mut messages = match client.sync_flags(request).await {
        Ok(response) => response.into_inner(),
        Err(status) => return failure_of(&status),
    };
    loop {
        match messages.message().await {
            Ok(Some(message)) => listener.snapshot(Snapshot {
                flags: message.flag_configuration,
                context: message.sync_context.map(from_struct),
            }),
            Ok(None) => return unreachable("the edge closed the stream"),
            Err(status) => return failure_of(&status),
        }
    }
}

fn from_struct(value: prost_types::Struct) -> Map<String, Value> {
    value.fields.into_iter().map(|(name, value)| (name, from_value(value))).collect()
}

fn from_value(value: prost_types::Value) -> Value {
    match value.kind {
        Some(Kind::BoolValue(b)) => b.into(),
        // A whole number is an integer again.
        Some(Kind::NumberValue(f)) if f.fract() == 0.0 && f.abs() < 9.0e15 => (f as i64).into(),
        Some(Kind::NumberValue(f)) => f.into(),
        Some(Kind::StringValue(s)) => s.into(),
        Some(Kind::StructValue(s)) => Value::Object(from_struct(s)),
        Some(Kind::ListValue(list)) => list.values.into_iter().map(from_value).collect(),
        Some(Kind::NullValue(_)) | None => Value::Null,
    }
}

impl FlagSource for GrpcSource {
    fn watch(&self, listener: Arc<dyn SourceListener>) -> Watch {
        let settings = match self.settings() {
            Ok(settings) => settings,
            Err(message) => {
                // Nothing will make wrong settings right. Not a matter of the network.
                listener.failure(Failure {
                    refused: true,
                    fatal: true,
                    message: format!("the settings cannot be used: {message}"),
                });
                return Watch::none();
            }
        };
        let (first, max) = (self.backoff, self.max_backoff);
        let task = tokio::spawn(async move {
            let mut pause = first;
            loop {
                let opened = tokio::time::Instant::now();
                let failure = stream(&settings, listener.as_ref()).await;
                if opened.elapsed() >= STABLE {
                    pause = first;
                }
                listener.failure(failure);
                tokio::time::sleep(pause).await;
                pause = pause.saturating_mul(2).min(max);
            }
        });
        let task = task.abort_handle();
        Watch::new(move || task.abort())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_struct() {
        let value = |kind| prost_types::Value { kind: Some(kind) };
        let inner = prost_types::Struct {
            fields: [("n".to_owned(), value(Kind::NumberValue(1.5)))].into(),
        };
        let list = prost_types::ListValue {
            values: vec![
                value(Kind::BoolValue(true)),
                value(Kind::NullValue(0)),
                prost_types::Value { kind: None },
            ],
        };
        let all = prost_types::Struct {
            fields: [
                ("s".to_owned(), value(Kind::StringValue("x".into()))),
                ("i".to_owned(), value(Kind::NumberValue(3.0))),
                ("o".to_owned(), value(Kind::StructValue(inner))),
                ("l".to_owned(), value(Kind::ListValue(list))),
            ]
            .into(),
        };
        assert_eq!(
            Value::Object(from_struct(all)),
            serde_json::json!({ "s": "x", "i": 3, "o": { "n": 1.5 }, "l": [true, null, null] })
        );
    }

    #[test]
    fn tells_refused_from_unreachable() {
        for code in
            [Code::Unauthenticated, Code::PermissionDenied, Code::NotFound, Code::InvalidArgument]
        {
            assert!(failure_of(&tonic::Status::new(code, "no")).refused);
        }
        for code in [Code::Unavailable, Code::ResourceExhausted, Code::Internal] {
            let failure = failure_of(&tonic::Status::new(code, ""));
            assert!(!failure.refused && !failure.message.is_empty());
        }
    }

    #[test]
    fn says_which_settings_cannot_be_used() {
        let check = |change: fn(&mut Options)| {
            let mut options = Options::new("127.0.0.1:1", "key\n");
            change(&mut options);
            GrpcSource::new(&options).settings().map(|_| ())
        };
        assert!(check(|_| ()).is_ok());
        assert!(check(|o| o.tls = Some(Tls::System)).is_ok());
        assert!(check(|o| o.project = Some("shop".into())).is_ok());
        assert!(check(|o| o.key = "a\nkey".into()).is_err());
        assert!(check(|o| o.project = Some("a\nb".into())).is_err());
        assert!(check(|o| o.address = "not an address".into()).is_err());
        assert!(
            check(|o| o.tls = Some(Tls::Roots(
                b"-----BEGIN CERTIFICATE-----\n!!\n-----END CERTIFICATE-----\n".to_vec()
            )))
            .is_err()
        );
    }
}
