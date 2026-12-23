//! flagd gRPC services, for flagd providers in in-process and RPC mode.

use std::collections::{BTreeMap, BTreeSet};
use std::pin::Pin;
use std::sync::Arc;

use biatec_engine::{Evaluation, EvaluationError, Reason};
use biatec_proto::auth;
use biatec_proto::flagd::{evaluation_v1 as v1, evaluation_v2 as v2, sync};
use biatec_proto::sync::SdkKeyKind;
use futures::Stream;
use prost_types::value::Kind;
use prost_types::{ListValue, Struct, Value as ProtoValue};
use serde_json::{Map, Number, Value};
use tonic::metadata::MetadataMap;
use tonic::{Request, Response, Status};

use crate::events::{Events, unit};
use crate::store::{Project, Store, unix_now};

#[derive(Clone)]
pub struct Flagd {
    pub store: Arc<Store>,
    pub events: Arc<Events>,
    pub require_key: bool,
}

type BoxStream<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

impl Flagd {
    /// Finds the project by SDK key, selector, or because it is the only one.
    fn project(&self, metadata: &MetadataMap, legacy: &str) -> Result<Arc<Project>, Status> {
        if let Some(key) = auth::bearer(metadata) {
            return match self.store.authenticate(key) {
                Some((project, SdkKeyKind::Server)) => Ok(project),
                _ => Err(Status::unauthenticated("a server SDK key is required")),
            };
        }
        if self.require_key {
            return Err(Status::unauthenticated("a server SDK key is required"));
        }
        let header = metadata.get("flagd-selector").and_then(|v| v.to_str().ok());
        let selector = header.unwrap_or(legacy).trim();
        if selector.is_empty() {
            let mut projects = self.store.projects();
            return match (projects.pop(), projects.is_empty()) {
                (Some(project), true) => Ok(project),
                (None, _) => Err(Status::unavailable("no state yet")),
                _ => Err(Status::invalid_argument("set the selector to flagSetId=<project>")),
            };
        }
        let name = selector.strip_prefix("flagSetId=").unwrap_or(selector);
        self.store.project(name).ok_or_else(|| Status::not_found(format!("no project '{name}'")))
    }

    fn resolve<T>(
        &self,
        metadata: &MetadataMap,
        flag: &str,
        context: Option<Struct>,
        convert: impl Fn(&Value) -> Option<T>,
    ) -> Result<Resolved<T>, Status> {
        let project = self.project(metadata, "")?;
        let context = Value::Object(context.map(to_map).unwrap_or_default());
        let now = unix_now();
        let e = project.flags.evaluate(flag, &context, now).map_err(to_status)?;
        let value = match e.value {
            None => None,
            Some(value) => {
                Some(convert(value).ok_or_else(|| Status::invalid_argument("TYPE_MISMATCH"))?)
            }
        };
        let name = &project.snapshot.project;
        self.events.count(name, flag, e.variant);
        if let (Some(experiment), Some(variant), Some(key)) =
            (project.exposed(flag, &context, now), e.variant, context["targetingKey"].as_str())
        {
            self.events.exposure(&experiment.id, unit(name, key), variant);
        }
        Ok(Resolved {
            value,
            reason: e.reason,
            variant: e.variant.map(str::to_owned),
            metadata: Some(to_struct(e.metadata)),
        })
    }

    /// Emits the changed flag keys after every update. RPC providers open this
    /// stream without their selector, and use it to clear their cache. Without
    /// one, the stream covers all projects.
    fn changes(&self, metadata: &MetadataMap) -> Result<BoxStream<(String, Struct)>, Status> {
        let anonymous = auth::bearer(metadata).is_none() && !self.require_key;
        let scope = if anonymous && metadata.get("flagd-selector").is_none() {
            if self.store.projects().is_empty() {
                return Err(Status::unavailable("no state yet"));
            }
            None
        } else {
            Some(self.project(metadata, "")?.snapshot.project.clone())
        };
        let store = self.store.clone();
        let start = (self.store.changes(), versions(&store, scope.as_deref()), true);
        let stream = futures::stream::unfold(start, move |(mut rx, known, first)| {
            let (store, scope) = (store.clone(), scope.clone());
            async move {
                if first {
                    let event = ("provider_ready".to_owned(), Struct::default());
                    return Some((Ok(event), (rx, known, false)));
                }
                loop {
                    rx.changed().await.ok()?;
                    let current = versions(&store, scope.as_deref());
                    let changed = changed_keys(&known, &current);
                    if changed.is_empty() {
                        continue;
                    }
                    let empty = || kind(Kind::StructValue(Struct::default()));
                    let flags =
                        Struct { fields: changed.into_iter().map(|k| (k, empty())).collect() };
                    let data = Struct {
                        fields: BTreeMap::from([("flags".into(), kind(Kind::StructValue(flags)))]),
                    };
                    let event = ("configuration_change".to_owned(), data);
                    return Some((Ok(event), (rx, current, false)));
                }
            }
        });
        Ok(Box::pin(stream))
    }
}

/// Revision and flag keys of each project.
type Versions = BTreeMap<String, (u64, BTreeSet<String>)>;

fn versions(store: &Store, scope: Option<&str>) -> Versions {
    store
        .projects()
        .iter()
        .filter(|p| scope.is_none_or(|name| p.snapshot.project == name))
        .map(|p| {
            let keys = p.flags.keys().map(str::to_owned).collect();
            (p.snapshot.project.clone(), (p.snapshot.revision, keys))
        })
        .collect()
}

/// All flags of projects with another revision, including removed flags.
fn changed_keys(before: &Versions, after: &Versions) -> BTreeSet<String> {
    let names: BTreeSet<_> = before.keys().chain(after.keys()).collect();
    names
        .into_iter()
        .filter(|n| before.get(*n).map(|v| v.0) != after.get(*n).map(|v| v.0))
        .flat_map(|n| [before.get(n), after.get(n)])
        .flatten()
        .flat_map(|(_, keys)| keys.iter().cloned())
        .collect()
}

struct Resolved<T> {
    value: Option<T>,
    reason: Reason,
    variant: Option<String>,
    metadata: Option<Struct>,
}

fn to_status(error: EvaluationError) -> Status {
    let message = error.code();
    match error {
        EvaluationError::FlagNotFound(_) => Status::not_found(message),
        EvaluationError::InvalidFlag { .. } => Status::data_loss(message),
        EvaluationError::UnknownVariant { .. } => Status::unknown(message),
    }
}

fn kind(kind: Kind) -> ProtoValue {
    ProtoValue { kind: Some(kind) }
}

fn to_proto(value: &Value) -> ProtoValue {
    kind(match value {
        Value::Null => Kind::NullValue(0),
        Value::Bool(b) => Kind::BoolValue(*b),
        Value::Number(n) => Kind::NumberValue(n.as_f64().unwrap_or_default()),
        Value::String(s) => Kind::StringValue(s.clone()),
        Value::Array(items) => {
            Kind::ListValue(ListValue { values: items.iter().map(to_proto).collect() })
        }
        Value::Object(map) => Kind::StructValue(to_struct(map)),
    })
}

fn to_struct(map: &Map<String, Value>) -> Struct {
    Struct { fields: map.iter().map(|(k, v)| (k.clone(), to_proto(v))).collect() }
}

fn to_map(value: Struct) -> Map<String, Value> {
    value.fields.into_iter().map(|(k, v)| (k, to_json(v))).collect()
}

fn to_json(value: ProtoValue) -> Value {
    match value.kind {
        None | Some(Kind::NullValue(_)) => Value::Null,
        Some(Kind::BoolValue(b)) => b.into(),
        Some(Kind::StringValue(s)) => s.into(),
        Some(Kind::ListValue(list)) => list.values.into_iter().map(to_json).collect(),
        Some(Kind::StructValue(s)) => Value::Object(to_map(s)),
        // Protobuf structs only have doubles; restore integers.
        Some(Kind::NumberValue(n)) if n.fract() == 0.0 && n.abs() < 9.0e15 => (n as i64).into(),
        Some(Kind::NumberValue(n)) => Number::from_f64(n).map_or(Value::Null, Value::Number),
    }
}

fn to_int(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_f64().map(|f| f as i64))
}

fn to_text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn to_object(value: &Value) -> Option<Struct> {
    value.as_object().map(to_struct)
}

#[tonic::async_trait]
impl sync::flag_sync_service_server::FlagSyncService for Flagd {
    type SyncFlagsStream = BoxStream<sync::SyncFlagsResponse>;

    #[allow(deprecated)]
    async fn sync_flags(
        &self,
        request: Request<sync::SyncFlagsRequest>,
    ) -> Result<Response<Self::SyncFlagsStream>, Status> {
        let project = self.project(request.metadata(), &request.get_ref().selector)?;
        let name = project.snapshot.project.clone();
        let store = self.store.clone();
        let start = (self.store.changes(), None);
        let stream = futures::stream::unfold(start, move |(mut rx, sent)| {
            let (store, name) = (store.clone(), name.clone());
            async move {
                loop {
                    let project = store.project(&name)?;
                    let revision = Some(project.snapshot.revision);
                    if revision != sent {
                        let response = sync::SyncFlagsResponse {
                            flag_configuration: project.definition.clone(),
                            sync_context: None,
                        };
                        return Some((Ok(response), (rx, revision)));
                    }
                    rx.changed().await.ok()?;
                }
            }
        });
        Ok(Response::new(Box::pin(stream)))
    }

    #[allow(deprecated)]
    async fn fetch_all_flags(
        &self,
        request: Request<sync::FetchAllFlagsRequest>,
    ) -> Result<Response<sync::FetchAllFlagsResponse>, Status> {
        let project = self.project(request.metadata(), &request.get_ref().selector)?;
        let flag_configuration = project.definition.clone();
        Ok(Response::new(sync::FetchAllFlagsResponse { flag_configuration }))
    }

    #[allow(deprecated)]
    async fn get_metadata(
        &self,
        _: Request<sync::GetMetadataRequest>,
    ) -> Result<Response<sync::GetMetadataResponse>, Status> {
        Ok(Response::new(sync::GetMetadataResponse { metadata: Some(Struct::default()) }))
    }
}

/// v1 has no way to say "no value": report a disabled flag as an error, so that
/// the provider uses the default from the code.
fn required<T: Default>(r: Resolved<T>) -> Result<(T, String), Status> {
    if r.reason == Reason::Disabled {
        return Err(Status::not_found("FLAG_DISABLED"));
    }
    Ok((r.value.unwrap_or_default(), r.variant.unwrap_or_default()))
}

#[allow(clippy::unnecessary_wraps)]
fn optional<T>(r: Resolved<T>) -> Result<(Option<T>, Option<String>), Status> {
    Ok((r.value, r.variant))
}

/// Implements an evaluation service. The attribute has to see complete methods,
/// so the macro produces the whole block.
macro_rules! evaluation_service {
    ($version:ident, $answer:expr,
     $($name:ident($request:ident) -> $response:ident, $convert:expr;)*
     { $($rest:tt)* }) => {
        #[tonic::async_trait]
        #[allow(deprecated)]
        impl $version::service_server::Service for Flagd {
            type EventStreamStream = BoxStream<$version::EventStreamResponse>;

            $(async fn $name(
                &self,
                request: Request<$version::$request>,
            ) -> Result<Response<$version::$response>, Status> {
                let (headers, _, request) = request.into_parts();
                let r = self.resolve(&headers, &request.flag_key, request.context, $convert)?;
                let (reason, metadata) = (r.reason.as_str().into(), r.metadata.clone());
                let (value, variant) = $answer(r)?;
                Ok(Response::new($version::$response { value, variant, reason, metadata }))
            })*

            $($rest)*
        }
    };
}

evaluation_service! {
    v1, required,
    resolve_boolean(ResolveBooleanRequest) -> ResolveBooleanResponse, Value::as_bool;
    resolve_string(ResolveStringRequest) -> ResolveStringResponse, to_text;
    resolve_float(ResolveFloatRequest) -> ResolveFloatResponse, Value::as_f64;
    resolve_int(ResolveIntRequest) -> ResolveIntResponse, to_int;
    resolve_object(ResolveObjectRequest) -> ResolveObjectResponse, |v| to_object(v).map(Some);
    {
    async fn resolve_all(
        &self,
        request: Request<v1::ResolveAllRequest>,
    ) -> Result<Response<v1::ResolveAllResponse>, Status> {
        use v1::any_flag::Value as Any;
        let project = self.project(request.metadata(), "")?;
        let context = request.into_inner().context.map(to_map).unwrap_or_default();
        let (context, now) = (Value::Object(context), unix_now());
        let any = |e: Evaluation| {
            let value = match e.value? {
                Value::Bool(b) => Any::BoolValue(*b),
                Value::String(s) => Any::StringValue(s.clone()),
                Value::Object(o) => Any::ObjectValue(to_struct(o)),
                other => Any::DoubleValue(other.as_f64()?),
            };
            Some(v1::AnyFlag {
                reason: e.reason.as_str().into(),
                variant: e.variant.unwrap_or_default().into(),
                value: Some(value),
                metadata: Some(to_struct(e.metadata)),
            })
        };
        let flags = project
            .flags
            .keys()
            .filter_map(|key| {
                let evaluation = project.flags.evaluate(key, &context, now).ok()?;
                Some((key.to_owned(), any(evaluation)?))
            })
            .collect();
        let metadata = Some(to_struct(&project.flags.metadata));
        Ok(Response::new(v1::ResolveAllResponse { flags, metadata }))
    }

    async fn event_stream(
        &self,
        request: Request<v1::EventStreamRequest>,
    ) -> Result<Response<Self::EventStreamStream>, Status> {
        use futures::StreamExt;
        let changes = self.changes(request.metadata())?;
        Ok(Response::new(Box::pin(changes.map(|event| {
            event.map(|(r#type, data)| v1::EventStreamResponse { r#type, data: Some(data) })
        }))))
    }
    }
}

evaluation_service! {
    v2, optional,
    resolve_boolean(ResolveBooleanRequest) -> ResolveBooleanResponse, Value::as_bool;
    resolve_string(ResolveStringRequest) -> ResolveStringResponse, to_text;
    resolve_float(ResolveFloatRequest) -> ResolveFloatResponse, Value::as_f64;
    resolve_int(ResolveIntRequest) -> ResolveIntResponse, to_int;
    resolve_object(ResolveObjectRequest) -> ResolveObjectResponse, to_object;
    {
    async fn event_stream(
        &self,
        request: Request<v2::EventStreamRequest>,
    ) -> Result<Response<Self::EventStreamStream>, Status> {
        use futures::StreamExt;
        let changes = self.changes(request.metadata())?;
        Ok(Response::new(Box::pin(changes.map(|event| {
            event.map(|(r#type, data)| v2::EventStreamResponse { r#type, data: Some(data) })
        }))))
    }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(revision: u64, keys: &[&str]) -> (u64, BTreeSet<String>) {
        (revision, keys.iter().map(|k| (*k).to_owned()).collect())
    }

    #[test]
    fn changed_keys_cover_only_projects_with_another_revision() {
        let before = Versions::from([
            ("same".into(), version(1, &["untouched"])),
            ("edited".into(), version(1, &["kept", "removed"])),
            ("gone".into(), version(4, &["deleted"])),
        ]);
        let after = Versions::from([
            ("same".into(), version(1, &["untouched"])),
            ("edited".into(), version(2, &["kept", "added"])),
        ]);
        let changed: Vec<_> = changed_keys(&before, &after).into_iter().collect();
        assert_eq!(changed, ["added", "deleted", "kept", "removed"]);
        assert!(changed_keys(&after, &after).is_empty());
    }
}
