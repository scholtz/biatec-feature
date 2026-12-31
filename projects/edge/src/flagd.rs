//! flagd gRPC services, for flagd providers in in-process and RPC mode.

use std::collections::{BTreeMap, BTreeSet};
use std::pin::Pin;
use std::sync::Arc;

use crate::http::BULK_STEPS;
use crate::http::OVER_FREE;
use biatec_engine::{Evaluation, EvaluationError, MAX_STEPS, Reason};
use biatec_proto::auth;
use biatec_proto::clock::Clock;
use biatec_proto::flagd::{evaluation_v1 as v1, evaluation_v2 as v2, sync};
use biatec_proto::sync::SdkKeyKind;
use futures::Stream;
use prost_types::value::Kind;
use prost_types::{ListValue, Struct, Value as ProtoValue};
use serde_json::{Map, Number, Value};
use tonic::metadata::MetadataMap;
use tonic::{Request, Response, Status};

use crate::events::{Events, unit};
use crate::store::{Project, Store};

#[derive(Clone)]
pub struct Flagd {
    pub store: Arc<Store>,
    pub events: Arc<Events>,
    pub require_key: bool,
    pub context_values: Arc<Map<String, Value>>,
    pub clock: Arc<dyn Clock>,
}

type BoxStream<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

impl Flagd {
    /// Values of the edge win over those of the application, as in flagd.
    fn context(&self, context: Option<Struct>) -> Value {
        let mut context = context.map(to_map).unwrap_or_default();
        context.extend(self.context_values.iter().map(|(k, v)| (k.clone(), v.clone())));
        Value::Object(context)
    }

    /// Finds the project by SDK key, selector, or because it is the only one.
    fn project(&self, metadata: &MetadataMap, legacy: &str) -> Result<Arc<Project>, Status> {
        if !self.store.is_ready() {
            return Err(Status::unavailable("no state yet"));
        }
        let state = self.store.state();
        if let Some(key) = auth::bearer(metadata) {
            return match state.authenticate(key) {
                Some((project, SdkKeyKind::Server)) => Ok(project),
                None if !state.is_complete() => {
                    Err(Status::unavailable("the key is not known yet"))
                }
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
        state.project(name).ok_or_else(|| match state.is_complete() {
            true => Status::not_found(format!("no project '{name}'")),
            false => Status::unavailable(format!("no project '{name}' yet")),
        })
    }

    /// As `project`, for what evaluates or hands out flags.
    fn paid_project(&self, metadata: &MetadataMap, legacy: &str) -> Result<Arc<Project>, Status> {
        let project = self.project(metadata, legacy)?;
        match self.clock.unix() < project.over_free_until {
            true => Err(Status::resource_exhausted(OVER_FREE)),
            false => Ok(project),
        }
    }

    fn resolve<T>(
        &self,
        metadata: &MetadataMap,
        flag: &str,
        context: Option<Struct>,
        convert: impl Fn(&Value) -> Option<T>,
    ) -> Result<Resolved<T>, Status> {
        let project = self.paid_project(metadata, "")?;
        self.events.request(&project.snapshot.project);
        let context = self.context(context);
        let now = self.clock.unix();
        let e = project.flags.evaluate(flag, &context, now).map_err(to_status)?;
        let value = match e.value {
            None => None,
            Some(value) => {
                Some(convert(value).ok_or_else(|| Status::invalid_argument("TYPE_MISMATCH"))?)
            }
        };
        let name = &project.snapshot.project;
        self.events.count(name, flag, e.variant);
        if let (Some(experiment), Some(variant), Some(key)) = (
            project.exposed(flag, &context, now, &mut { MAX_STEPS }),
            e.variant,
            context["targetingKey"].as_str(),
        ) {
            self.events.exposure(name, &experiment.id, unit(name, key), variant);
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
        // Before the key is checked, so that no revocation is missed.
        let changes = self.store.changes();
        let anonymous = auth::bearer(metadata).is_none() && !self.require_key;
        let scope = if anonymous && metadata.get("flagd-selector").is_none() {
            if !self.store.is_ready() || self.store.projects().is_empty() {
                return Err(Status::unavailable("no state yet"));
            }
            None
        } else {
            Some(self.project(metadata, "")?.snapshot.project.clone())
        };
        let key = auth::bearer(metadata).map(str::to_owned);
        let store = self.store.clone();
        let clock = self.clock.clone();
        let start = (changes, versions(&store, scope.as_deref()), true);
        let stream = futures::stream::unfold(start, move |(mut rx, known, first)| {
            let (store, scope, key) = (store.clone(), scope.clone(), key.clone());
            let clock = clock.clone();
            async move {
                if first {
                    let event = ("provider_ready".to_owned(), Struct::default());
                    return Some((Ok(event), (rx, known, false)));
                }
                loop {
                    rx.changed().await.ok()?;
                    if revoked(&store, key.as_deref()) {
                        return Some((Err(key_revoked()), (rx, known, false)));
                    }
                    let mut current = versions(&store, scope.as_deref());
                    hold_back(&store, clock.unix(), &known, &mut current);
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

/// Whether a stream has to end, because its key is not valid any more.
fn revoked(store: &Store, key: Option<&str>) -> bool {
    key.is_some_and(|k| !matches!(store.authenticate(k), Some((_, SdkKeyKind::Server))))
}

/// Providers only notice the end of a stream if it is an error.
fn key_revoked() -> Status {
    Status::unauthenticated("the key was revoked")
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

/// Keeps what a stream already knows about projects whose evaluations are
/// refused. A provider drops its cached values when it hears of a change, and
/// could not ask for new ones. It hears of it after the refusal has ended.
fn hold_back(store: &Store, now: i64, known: &Versions, current: &mut Versions) {
    for project in store.projects().iter().filter(|p| now < p.over_free_until) {
        let name = &project.snapshot.project;
        if let (Some(before), Some(after)) = (known.get(name), current.get_mut(name)) {
            after.clone_from(before);
        }
    }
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
        EvaluationError::UnknownVariant { .. } | EvaluationError::TooManySteps(_) => {
            Status::unknown(message)
        }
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

/// A number with decimals is not an integer: flagd reports a mismatch, and cutting them off
/// would give the application a value that nobody configured.
fn to_int(value: &Value) -> Option<i64> {
    // From -2^63 to just below 2^63: `as` would clamp anything beyond.
    const END: f64 = 9_223_372_036_854_775_808.0;
    let whole = |f: &f64| f.fract() == 0.0 && (-END..END).contains(f);
    value.as_i64().or_else(|| value.as_f64().filter(whole).map(|f| f as i64))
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
        let project = self.paid_project(request.metadata(), &request.get_ref().selector)?;
        let name = project.snapshot.project.clone();
        let key = auth::bearer(request.metadata()).map(str::to_owned);
        let store = self.store.clone();
        let values = self.context_values.clone();
        let events = self.events.clone();
        let clock = self.clock.clone();
        let start = (self.store.changes(), None);
        let stream = futures::stream::unfold(start, move |(mut rx, sent)| {
            let (store, name, values) = (store.clone(), name.clone(), values.clone());
            let (events, clock) = (events.clone(), clock.clone());
            let key = key.clone();
            async move {
                loop {
                    if revoked(&store, key.as_deref()) {
                        return Some((Err(key_revoked()), (rx, sent)));
                    }
                    let project = store.project(&name)?;
                    if clock.unix() < project.over_free_until {
                        let refused = Status::resource_exhausted(OVER_FREE);
                        return Some((Err(refused), (rx, sent)));
                    }
                    let revision = Some(project.snapshot.revision);
                    if revision != sent {
                        events.request(&name);
                        let response = sync::SyncFlagsResponse {
                            flag_configuration: project.definition.clone(),
                            sync_context: Some(to_struct(&values)),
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
        let project = self.paid_project(request.metadata(), &request.get_ref().selector)?;
        self.events.request(&project.snapshot.project);
        let flag_configuration = project.definition.clone();
        Ok(Response::new(sync::FetchAllFlagsResponse { flag_configuration }))
    }

    #[allow(deprecated)]
    async fn get_metadata(
        &self,
        request: Request<sync::GetMetadataRequest>,
    ) -> Result<Response<sync::GetMetadataResponse>, Status> {
        if self.require_key {
            self.project(request.metadata(), "")?;
        }
        Ok(Response::new(sync::GetMetadataResponse {
            metadata: Some(to_struct(&self.context_values)),
        }))
    }
}

/// v1 has no way to say "no value": report it as an error, as flagd does, so that the provider
/// uses the default from the code. Otherwise `false`, `0` or nothing would be served.
fn required<T>(r: Resolved<T>) -> Result<(T, String), Status> {
    if r.reason == Reason::Disabled {
        return Err(Status::not_found("FLAG_DISABLED"));
    }
    let value = r.value.ok_or_else(|| Status::not_found("FLAG_NOT_FOUND"))?;
    Ok((value, r.variant.unwrap_or_default()))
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
        let project = self.paid_project(request.metadata(), "")?;
        self.events.request(&project.snapshot.project);
        let (context, now) = (self.context(request.into_inner().context), self.clock.unix());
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
        let mut left = BULK_STEPS;
        let flags = project
            .flags
            .keys()
            .filter_map(|key| {
                let evaluation =
                    project.flags.evaluate_within(key, &context, now, &mut left).ok()?;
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
#[path = "flagd_conformance.rs"]
mod conformance;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::tests::Stopped;
    use crate::store::tests::snapshot;
    use biatec_proto::sync::SnapshotContent;
    use futures::{FutureExt, StreamExt};
    use prost::Message;
    use sync::flag_sync_service_server::FlagSyncService;
    use tonic::Code;

    const FLAGS: &str = r#"{"flags":{
        "bool":{"state":"ENABLED","variants":{"on":true,"off":false},"defaultVariant":"off",
            "targeting":{"if":[{"==":[{"var":"region"},"eu"]},"on"]}},
        "text":{"state":"ENABLED","variants":{"a":"A"},"defaultVariant":"a"},
        "num":{"state":"ENABLED","variants":{"a":1.5},"defaultVariant":"a"},
        "obj":{"state":"ENABLED","variants":{"a":{"x":[1,null,"y"]}},"defaultVariant":"a"},
        "int":{"state":"ENABLED","variants":{"a":7},"defaultVariant":"a"},
        "off":{"state":"DISABLED","variants":{"on":true},"defaultVariant":"on"},
        "open":{"state":"ENABLED","variants":{"on":true}},
        "bad":{"state":"ENABLED","variants":{},"defaultVariant":"on"},
        "lost":{"state":"ENABLED","variants":{"on":true},"defaultVariant":"on",
            "targeting":{"cat":["nope"]}}}}"#;

    fn flagd(projects: &[&str], require_key: bool) -> Flagd {
        let store = Arc::new(Store::empty());
        for project in projects {
            store.install(snapshot(project, 1, FLAGS), false).unwrap();
        }
        if !projects.is_empty() {
            let names: Vec<String> = projects.iter().map(|p| (*p).to_owned()).collect();
            store.retain(&names).unwrap();
        }
        let context_values = Map::from_iter([("region".into(), "eu".into())]);
        Flagd {
            store,
            events: Arc::default(),
            require_key,
            context_values: context_values.into(),
            clock: Arc::new(Stopped::default()),
        }
    }

    fn with<T>(name: &'static str, value: &str, message: T) -> Request<T> {
        let mut request = Request::new(message);
        request.metadata_mut().insert(name, value.parse().unwrap());
        request
    }

    #[tokio::test]
    async fn both_versions_answer_all_types() {
        macro_rules! check {
            ($version:ident, $wrap:expr) => {{
                use $version::service_server::Service;
                let flagd = flagd(&["shop"], false);
                macro_rules! ask {
                    ($method:ident, $request:ident, $flag:literal) => {
                        flagd
                            .$method(Request::new($version::$request {
                                flag_key: $flag.into(),
                                ..Default::default()
                            }))
                            .await
                            .map(Response::into_inner)
                    };
                }
                let bool = ask!(resolve_boolean, ResolveBooleanRequest, "bool").unwrap();
                assert_eq!((bool.value, bool.reason.as_str()), ($wrap(true), "TARGETING_MATCH"));
                let text = ask!(resolve_string, ResolveStringRequest, "text").unwrap();
                assert_eq!((text.value, text.reason.as_str()), ($wrap("A".to_owned()), "STATIC"));
                let float = ask!(resolve_float, ResolveFloatRequest, "num").unwrap();
                assert_eq!(float.value, $wrap(1.5));
                let cut = ask!(resolve_int, ResolveIntRequest, "num").unwrap_err();
                assert_eq!(cut.code(), Code::InvalidArgument, "1.5 is not an integer");
                assert_eq!(ask!(resolve_int, ResolveIntRequest, "int").unwrap().value, $wrap(7));
                let object = ask!(resolve_object, ResolveObjectRequest, "obj").unwrap().value;
                let object = Value::Object(to_map(object.unwrap()));
                assert_eq!(object, serde_json::json!({"x": [1, null, "y"]}));
                for (flag, code, message) in [
                    ("missing", Code::NotFound, "FLAG_NOT_FOUND"),
                    ("text", Code::InvalidArgument, "TYPE_MISMATCH"),
                    ("bad", Code::DataLoss, "PARSE_ERROR"),
                    ("lost", Code::Unknown, "GENERAL"),
                ] {
                    let request =
                        $version::ResolveBooleanRequest { flag_key: flag.into(), ..Default::default() };
                    let error = flagd.resolve_boolean(Request::new(request)).await.unwrap_err();
                    assert_eq!((error.code(), error.message()), (code, message));
                }
            }};
        }
        check!(v1, |v| v);
        check!(v2, Some);
    }

    #[test]
    fn only_whole_numbers_are_integers() {
        for (value, expected) in [
            ("3", Some(3)),
            ("3.0", Some(3)),
            ("-7", Some(-7)),
            ("3.5", None),
            ("1e30", None),
            ("9223372036854775808", None),
            ("-9.3e18", None),
        ] {
            assert_eq!(to_int(&serde_json::from_str(value).unwrap()), expected, "{value}");
        }
    }

    #[tokio::test]
    async fn a_flag_without_a_value_leaves_the_decision_to_the_application() {
        let flagd = flagd(&["shop"], false);
        let ask =
            |key: &str| v2::ResolveBooleanRequest { flag_key: key.into(), ..Default::default() };
        use v2::service_server::Service;
        for (flag, reason) in [("off", "DISABLED"), ("open", "DEFAULT")] {
            let answer = flagd.resolve_boolean(Request::new(ask(flag))).await.unwrap().into_inner();
            assert_eq!(
                (answer.value, answer.variant, answer.reason.as_str()),
                (None, None, reason)
            );
        }
        // v1 cannot leave a value out, so it has to refuse: also for a flag that only has no
        // default.
        for (key, message) in [("off", "FLAG_DISABLED"), ("open", "FLAG_NOT_FOUND")] {
            let ask = v1::ResolveBooleanRequest { flag_key: key.into(), ..Default::default() };
            let error = v1::service_server::Service::resolve_boolean(&flagd, Request::new(ask));
            let error = error.await.unwrap_err();
            assert_eq!((error.code(), error.message()), (Code::NotFound, message));
        }
        let all =
            v1::service_server::Service::resolve_all(&flagd, Request::new(Default::default()));
        let keys: Vec<_> = all.await.unwrap().into_inner().flags.into_keys().collect();
        assert_eq!(
            BTreeSet::from_iter(keys),
            ["bool", "int", "num", "obj", "text"].map(String::from).into()
        );
    }

    #[tokio::test]
    async fn the_project_comes_from_the_key_or_the_selector() {
        let all = || sync::FetchAllFlagsRequest::default();
        let two = flagd(&["a", "b"], false);
        let code = |r: Result<Response<sync::FetchAllFlagsResponse>, Status>| {
            r.map(|_| ()).map_err(|e| e.code())
        };
        for (request, expected) in [
            (Request::new(all()), Err(Code::InvalidArgument)),
            (with("flagd-selector", "flagSetId=b", all()), Ok(())),
            (with("flagd-selector", "c", all()), Err(Code::NotFound)),
            (with("authorization", "Bearer server-a", all()), Ok(())),
            (with("authorization", "Bearer client-a", all()), Err(Code::Unauthenticated)),
        ] {
            assert_eq!(code(two.fetch_all_flags(request).await), expected);
        }
        let strict = flagd(&["a"], true);
        assert_eq!(
            code(strict.fetch_all_flags(Request::new(all())).await),
            Err(Code::Unauthenticated)
        );
        // The upstream may have a new key or project that is not here.
        two.store.disconnected();
        for (name, value) in [("flagd-selector", "c"), ("authorization", "Bearer server-c")] {
            let result = two.fetch_all_flags(with(name, value, all())).await;
            assert_eq!(code(result), Err(Code::Unavailable));
        }
        let empty = flagd(&[], false);
        // The first project alone is not the whole state.
        empty.store.install(snapshot("b", 1, FLAGS), false).unwrap();
        let events =
            v2::service_server::Service::event_stream(&empty, Request::new(Default::default()));
        assert_eq!(events.await.err().unwrap().code(), Code::Unavailable);
        let request = with("authorization", "Bearer server-a", all());
        assert_eq!(code(empty.fetch_all_flags(request).await), Err(Code::Unavailable));
    }

    #[tokio::test]
    async fn streams_send_the_state_the_context_and_changes() {
        use v2::service_server::Service;
        let flagd = flagd(&["shop"], false);
        let sync = flagd.sync_flags(Request::new(Default::default())).await.unwrap();
        let mut sync = sync.into_inner();
        let mut events =
            flagd.event_stream(Request::new(Default::default())).await.unwrap().into_inner();
        let first = sync.next().await.unwrap().unwrap();
        assert!(first.flag_configuration.contains("\"bool\""));
        assert_eq!(first.sync_context, Some(to_struct(&flagd.context_values)));
        assert_eq!(events.next().await.unwrap().unwrap().r#type, "provider_ready");

        let new = r#"{"flags":{"new":{"state":"DISABLED","variants":{"on":true}}}}"#;
        flagd.store.install(snapshot("shop", 2, new), false).unwrap();
        assert!(sync.next().await.unwrap().unwrap().flag_configuration.contains("\"new\""));
        let event = events.next().await.unwrap().unwrap();
        assert_eq!(event.r#type, "configuration_change");
        let changed = to_map(event.data.unwrap());
        assert!(changed["flags"].get("new").is_some() && changed["flags"].get("bool").is_some());
    }

    #[tokio::test]
    async fn streams_keep_cached_values_while_a_project_is_stopped() {
        use v2::service_server::Service;
        let flagd = flagd(&["shop"], false);
        let mut events =
            flagd.event_stream(Request::new(Default::default())).await.unwrap().into_inner();
        assert_eq!(events.next().await.unwrap().unwrap().r#type, "provider_ready");

        let mut over = snapshot("shop", 2, FLAGS);
        let mut content = SnapshotContent::decode(over.content.as_slice()).unwrap();
        content.over_free_until = 100;
        over.content = content.encode_to_vec();
        over.checksum = biatec_proto::sha256(&over.content).to_vec();
        flagd.store.install(over, false).unwrap();
        assert!(events.next().now_or_never().is_none());

        // What changed in the meantime is heard after the stop.
        flagd.store.install(snapshot("shop", 3, FLAGS), false).unwrap();
        let event = events.next().now_or_never().unwrap().unwrap().unwrap();
        assert_eq!(event.r#type, "configuration_change");
    }

    #[tokio::test]
    async fn streams_end_when_their_key_is_revoked() {
        use v2::service_server::Service;
        let flagd = flagd(&["shop", "other"], true);
        let key = "Bearer server-shop";
        let sync = flagd.sync_flags(with("authorization", key, Default::default())).await;
        let mut sync = sync.unwrap().into_inner();
        let events = flagd.event_stream(with("authorization", key, Default::default())).await;
        let mut events = events.unwrap().into_inner();
        assert!(sync.next().await.is_some() && events.next().await.is_some());

        let mut rotated = snapshot("renamed", 2, FLAGS);
        rotated.project = "shop".into();
        flagd.store.install(rotated, false).unwrap();
        let codes = [sync.next().await.unwrap().err(), events.next().await.unwrap().err()];
        assert_eq!(codes.map(|e| e.unwrap().code()), [Code::Unauthenticated; 2]);
    }

    #[tokio::test]
    async fn values_of_the_edge_need_a_key_when_one_is_required() {
        for (require_key, request, allowed) in [
            (false, Request::new(Default::default()), true),
            (true, Request::new(Default::default()), false),
            (true, with("authorization", "Bearer server-a", Default::default()), true),
            (true, with("authorization", "Bearer client-a", Default::default()), false),
        ] {
            let answer = flagd(&["a", "b"], require_key).get_metadata(request).await;
            assert_eq!(answer.is_ok(), allowed);
        }
    }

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
