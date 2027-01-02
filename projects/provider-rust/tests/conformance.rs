//! The Gherkin suites of the OpenFeature specification 0.9.0 (Appendix B and the provider
//! conformance suite), through the Rust SDK and the provider, against an edge that speaks the
//! sync protocol. `node scripts/fetch-conformance.mjs` downloads them.
//!
//! Where a step needs what the SDK does not have (a default value, events, a status, a not ready
//! provider), it goes through what the provider offers instead. What cannot be done at all is
//! excluded below, and the numbers say what must happen: a scenario that is lost or skipped
//! without anybody deciding it fails the run.

mod common;

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use biatec_feature_provider::{
    BiatecFeatureProvider, Detailed, EventKind, ProviderEvent, ProviderState, detailed,
};
use common::{Edge, until};
use cucumber::{World as _, gherkin, given, then, when};
use open_feature::provider::{FeatureProvider, ProviderMetadata, ResolutionDetails};
use open_feature::{
    Client, EvaluationContext, EvaluationContextFieldValue, EvaluationDetails, EvaluationError,
    EvaluationOptions, EvaluationReason, EvaluationResult, FlagMetadataValue, Hook, HookContext,
    HookHints, HookWrapper, OpenFeature, StructValue, Value,
};
use serde_json::{Map, json};

const ASSETS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../.conformance/openfeature/assets");

/// The context that reached the provider, which is what the suite of context merging reads.
type Seen = Arc<Mutex<Option<EvaluationContext>>>;

/// The provider, noting the context that it is given.
struct Recording(BiatecFeatureProvider, Seen);

#[async_trait]
impl FeatureProvider for Recording {
    async fn initialize(&mut self, context: &EvaluationContext) {
        self.0.initialize(context).await;
    }
    fn metadata(&self) -> &ProviderMetadata {
        self.0.metadata()
    }
    fn hooks(&self) -> &[HookWrapper] {
        self.0.hooks()
    }
    async fn resolve_bool_value(
        &self,
        flag: &str,
        context: &EvaluationContext,
    ) -> EvaluationResult<ResolutionDetails<bool>> {
        *self.1.lock().unwrap() = Some(context.clone());
        self.0.resolve_bool_value(flag, context).await
    }
    async fn resolve_int_value(
        &self,
        flag: &str,
        context: &EvaluationContext,
    ) -> EvaluationResult<ResolutionDetails<i64>> {
        self.0.resolve_int_value(flag, context).await
    }
    async fn resolve_float_value(
        &self,
        flag: &str,
        context: &EvaluationContext,
    ) -> EvaluationResult<ResolutionDetails<f64>> {
        self.0.resolve_float_value(flag, context).await
    }
    async fn resolve_string_value(
        &self,
        flag: &str,
        context: &EvaluationContext,
    ) -> EvaluationResult<ResolutionDetails<String>> {
        self.0.resolve_string_value(flag, context).await
    }
    async fn resolve_struct_value(
        &self,
        flag: &str,
        context: &EvaluationContext,
    ) -> EvaluationResult<ResolutionDetails<StructValue>> {
        self.0.resolve_struct_value(flag, context).await
    }
}

/// What a hook was given.
#[derive(Debug, Clone, Default)]
struct Stage {
    details: Option<EvaluationDetails<Value>>,
}

/// Notes what each stage was given, and the order of the stages.
#[derive(Clone, Default)]
struct Recorder {
    name: &'static str,
    calls: Arc<Mutex<HashMap<&'static str, Stage>>>,
    order: Arc<Mutex<Vec<String>>>,
}

impl Recorder {
    fn note(&self, stage: &'static str, details: Option<&EvaluationDetails<Value>>) {
        self.order.lock().unwrap().push(format!("{}:{stage}", self.name));
        self.calls.lock().unwrap().insert(stage, Stage { details: details.cloned() });
    }
}

#[async_trait]
impl Hook for Recorder {
    async fn before<'a>(
        &self,
        _: &HookContext<'a>,
        _: Option<&'a HookHints>,
    ) -> Result<Option<EvaluationContext>, EvaluationError> {
        self.note("before", None);
        Ok(None)
    }
    async fn after<'a>(
        &self,
        _: &HookContext<'a>,
        details: &EvaluationDetails<Value>,
        _: Option<&'a HookHints>,
    ) -> Result<(), EvaluationError> {
        self.note("after", Some(details));
        Ok(())
    }
    async fn error<'a>(&self, _: &HookContext<'a>, _: &EvaluationError, _: Option<&'a HookHints>) {
        self.note("error", None);
    }
    async fn finally<'a>(
        &self,
        _: &HookContext<'a>,
        details: &EvaluationDetails<Value>,
        _: Option<&'a HookHints>,
    ) {
        self.note("finally", Some(details));
    }
}

/// A before hook that adds to the context.
struct Adding(Vec<(String, String)>);

#[async_trait]
impl Hook for Adding {
    async fn before<'a>(
        &self,
        context: &HookContext<'a>,
        _: Option<&'a HookHints>,
    ) -> Result<Option<EvaluationContext>, EvaluationError> {
        let mut out = context.evaluation_context.clone();
        for (key, value) in &self.0 {
            out.add_custom_field(key.clone(), value.clone());
        }
        Ok(Some(out))
    }
    async fn after<'a>(
        &self,
        _: &HookContext<'a>,
        _: &EvaluationDetails<Value>,
        _: Option<&'a HookHints>,
    ) -> Result<(), EvaluationError> {
        Ok(())
    }
    async fn error<'a>(&self, _: &HookContext<'a>, _: &EvaluationError, _: Option<&'a HookHints>) {}
    async fn finally<'a>(
        &self,
        _: &HookContext<'a>,
        _: &EvaluationDetails<Value>,
        _: Option<&'a HookHints>,
    ) {
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Answer {
    value: Value,
    variant: Option<String>,
    reason: Option<EvaluationReason>,
    code: String,
    message: String,
    flag_key: String,
    metadata: HashMap<String, FlagMetadataValue>,
}

fn answer<T: Into<Value>>(detailed: Detailed<T>) -> Answer {
    let Detailed { details, error } = detailed;
    Answer {
        value: details.value.into(),
        variant: details.variant,
        reason: details.reason,
        code: error.as_ref().map(|e| e.code.to_string()).unwrap_or_default(),
        message: error.and_then(|e| e.message).unwrap_or_default(),
        flag_key: details.flag_key,
        metadata: details.flag_metadata.values,
    }
}

#[derive(Default, cucumber::World)]
struct World {
    /// The canonical flags of the provider suite, or the flags of Appendix B.
    canonical: bool,
    cache: bool,
    api: OpenFeature,
    client: Option<Client>,
    provider: Option<BiatecFeatureProvider>,
    /// A provider that is not ready cannot be asked through a client of this SDK.
    direct: bool,
    edge: Option<Edge>,
    seen: Seen,
    flag: (String, String, Option<Value>),
    context: EvaluationContext,
    original: Option<EvaluationContext>,
    answer: Option<Answer>,
    remembered: Option<Value>,
    events: Arc<Mutex<HashMap<&'static str, Vec<ProviderEvent>>>>,
    recorder: Recorder,
    options: Option<EvaluationOptions>,
    levels: HashMap<String, Vec<(String, String)>>,
    precedence: Vec<String>,
    shutdown: Duration,
}

impl std::fmt::Debug for World {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "World {{ flag: {:?}, answer: {:?} }}", self.flag, self.answer)
    }
}

fn spec_file(path: &str) -> serde_json::Value {
    let text = std::fs::read_to_string(format!("{ASSETS}/{path}"))
        .expect("the specification is missing, run: node scripts/fetch-conformance.mjs");
    serde_json::from_str(&text).unwrap()
}

/// The flags of Appendix B say targeting in CEL. These are the same rules in the language of flagd.
fn test_flags() -> serde_json::Value {
    let macrosoft = json!({ "==": [{ "var": "email" }, "ballmer@macrosoft.com"] });
    let mut flags = Map::new();
    for (key, flag) in spec_file("gherkin/test-flags.json").as_object().unwrap() {
        let mut out = json!({
            "state": if flag["disabled"] == true { "DISABLED" } else { "ENABLED" },
            "variants": flag["variants"],
        });
        if !flag["defaultVariant"].is_null() {
            out["defaultVariant"] = flag["defaultVariant"].clone();
        }
        if !flag["flagMetadata"].is_null() {
            out["metadata"] = flag["flagMetadata"].clone();
        }
        if let Some(rule) = flag["contextEvaluator"].as_str() {
            out["targeting"] = match rule {
                "email == 'ballmer@macrosoft.com' ? 'zero' : ''" => {
                    json!({ "if": [macrosoft, "zero", null] })
                }
                "!customer && email == 'ballmer@macrosoft.com' && age > 10 ? 'internal' : ''" => {
                    json!({ "if": [
                    { "and": [{ "!": [{ "var": "customer" }] }, macrosoft, { ">": [{ "var": "age" }, 10] }] },
                    "internal", null
                ] })
                }
                other => panic!("no translation for the rule of {key}: {other}"),
            };
        }
        flags.insert(key.clone(), out);
    }
    // Only the deprecated evaluation.feature asks for this one; it is the flag of flagd-testbed.
    let is = |name: &str, value: serde_json::Value| json!({ "==": [{ "var": name }, value] });
    flags.insert("context-aware".into(), json!({
        "state": "ENABLED",
        "variants": { "internal": "INTERNAL", "external": "EXTERNAL" },
        "defaultVariant": "external",
        "targeting": { "if": [{ "and": [is("fn", json!("Sulisław")), is("ln", json!("Świętopełk")),
            is("age", json!(29)), is("customer", json!("false"))] }, "internal", null] }
    }));
    flags.into()
}

fn canonical_flags() -> serde_json::Value {
    spec_file("provider-tck/flags/canonical-flags.json")["flags"].clone()
}

fn value_of(json: &serde_json::Value) -> Value {
    match json {
        serde_json::Value::Bool(b) => Value::Bool(*b),
        serde_json::Value::Number(n) => {
            n.as_i64().map_or_else(|| Value::Float(n.as_f64().unwrap()), Value::Int)
        }
        serde_json::Value::String(s) => Value::String(s.clone()),
        serde_json::Value::Array(items) => Value::Array(items.iter().map(value_of).collect()),
        serde_json::Value::Object(map) => Value::Struct(StructValue {
            fields: map.iter().map(|(k, v)| (k.clone(), value_of(v))).collect(),
        }),
        serde_json::Value::Null => panic!("no null in a value of the SDK"),
    }
}

fn typed(kind: &str, text: &str) -> Value {
    let plain = text.replace("\\\"", "\"");
    match kind.to_lowercase().as_str() {
        "boolean" => Value::Bool(plain == "true"),
        "integer" => Value::Int(plain.parse().unwrap()),
        "float" => Value::Float(plain.parse().unwrap()),
        "object" => value_of(&serde_json::from_str(&plain).unwrap()),
        _ => Value::String(plain),
    }
}

impl World {
    async fn edge(&mut self) -> Edge {
        Edge::start(Some(if self.canonical { canonical_flags() } else { test_flags() })).await
    }

    /// Registers the provider with the SDK, and keeps the edge.
    async fn register(&mut self, provider: BiatecFeatureProvider) {
        let events = self.events.clone();
        for (name, kind) in [
            ("ready", EventKind::Ready),
            ("stale", EventKind::Stale),
            ("error", EventKind::Error),
            ("change", EventKind::ConfigurationChanged),
        ] {
            let events = events.clone();
            provider.on(kind, move |event| {
                events.lock().unwrap().entry(name).or_default().push(event.clone())
            });
        }
        self.api.set_provider(Recording(provider.clone(), self.seen.clone())).await;
        self.client = Some(self.api.create_client());
        self.provider = Some(provider);
    }

    async fn evaluate(&mut self) {
        let (kind, key, fallback) = self.flag.clone();
        let fallback = fallback.expect("a fallback");
        let context = self.context.clone();
        let options = self.options.as_ref();
        let (client, context) = (self.client.as_ref(), Some(&context));
        macro_rules! get {
            ($method:ident, $resolve:ident, $default:expr) => {{
                let result = if self.direct {
                    let provider = self.provider.as_ref().unwrap();
                    provider.$resolve(&key, context.unwrap()).await.map(|details| {
                        EvaluationDetails {
                            flag_key: key.clone(),
                            value: details.value,
                            reason: details.reason,
                            variant: details.variant,
                            flag_metadata: details.flag_metadata.unwrap_or_default(),
                        }
                    })
                } else {
                    client.unwrap().$method(&key, context, options).await
                };
                answer(detailed(&key, $default, result))
            }};
        }
        let answer = match kind.to_lowercase().as_str() {
            "boolean" => get!(get_bool_details, resolve_bool_value, fallback.as_bool().unwrap()),
            "integer" => get!(get_int_details, resolve_int_value, fallback.as_i64().unwrap()),
            "float" => get!(get_float_details, resolve_float_value, fallback.as_f64().unwrap()),
            "string" => get!(
                get_string_details,
                resolve_string_value,
                fallback.as_str().unwrap().to_owned()
            ),
            "object" => {
                let default = fallback.as_struct().unwrap().clone();
                let result = if self.direct {
                    let provider = self.provider.as_ref().unwrap();
                    provider.resolve_struct_value(&key, context.unwrap()).await.map(|details| {
                        EvaluationDetails {
                            flag_key: key.clone(),
                            value: details.value,
                            reason: details.reason,
                            variant: details.variant,
                            flag_metadata: details.flag_metadata.unwrap_or_default(),
                        }
                    })
                } else {
                    client.unwrap().get_struct_details::<Fields>(&key, context, options).await.map(
                        |d| EvaluationDetails {
                            flag_key: d.flag_key,
                            value: d.value.0,
                            reason: d.reason,
                            variant: d.variant,
                            flag_metadata: d.flag_metadata,
                        },
                    )
                };
                let Detailed { details, error } = detailed(&key, default, result);
                answer(Detailed {
                    details: EvaluationDetails {
                        flag_key: details.flag_key,
                        value: Value::Struct(details.value),
                        reason: details.reason,
                        variant: details.variant,
                        flag_metadata: details.flag_metadata,
                    },
                    error,
                })
            }
            other => panic!("no type {other}"),
        };
        self.answer = Some(answer);
    }

    fn answer(&self) -> &Answer {
        self.answer.as_ref().expect("nothing was evaluated")
    }

    fn provider(&self) -> &BiatecFeatureProvider {
        self.provider.as_ref().expect("no provider")
    }
}

/// A structure as the SDK hands it to a type of the application.
struct Fields(StructValue);

#[allow(clippy::infallible_try_from)] // the SDK asks for TryFrom
impl TryFrom<StructValue> for Fields {
    type Error = std::convert::Infallible;

    fn try_from(value: StructValue) -> Result<Self, Self::Error> {
        Ok(Self(value))
    }
}

// ---- providers

#[given(regex = r"^a stable provider(?: with retrievable context is registered)?$")]
async fn stable(world: &mut World) {
    let edge = world.edge().await;
    let mut options = edge.options();
    options.cache = world.cache.then_some(100);
    world.edge = Some(edge);
    world.register(BiatecFeatureProvider::new(options).unwrap()).await;
}

#[given("a not ready provider")]
async fn not_ready(world: &mut World) {
    // The registry of the SDK is locked while a provider is initialized, so a client cannot ask
    // it: the provider is asked itself.
    world.direct = true;
    world.provider = Some(
        BiatecFeatureProvider::new(biatec_feature_provider::Options::new("127.0.0.1:1", "k"))
            .unwrap(),
    );
}

#[given("a error provider")]
async fn refused(world: &mut World) {
    let edge = Edge::refusing().await;
    let provider = edge.provider();
    world.edge = Some(edge);
    world.register(provider).await;
}

#[given("a stale provider")]
async fn stale(world: &mut World) {
    stable(world).await;
    world.edge.as_mut().unwrap().stop().await;
    let provider = world.provider().clone();
    until(|| provider.state() == ProviderState::Stale).await;
}

// A key that no header can hold: the settings can never work.
#[given("a fatal provider")]
async fn fatal(world: &mut World) {
    let edge = world.edge().await;
    let mut options = edge.options();
    options.key = "a\nkey".into();
    world.edge = Some(edge);
    world.register(BiatecFeatureProvider::new(options).unwrap()).await;
}

#[given("a unavailable provider")]
async fn unavailable(world: &mut World) {
    let mut options = biatec_feature_provider::Options::new("127.0.0.1:1", "k");
    options.connect_timeout = Duration::from_millis(500);
    world.register(BiatecFeatureProvider::new(options).unwrap()).await;
}

#[then(expr = "the provider status should be {string}")]
async fn status(world: &mut World, expected: String) {
    let state =
        format!("{:?}", world.provider().state()).to_uppercase().replace("NOTREADY", "NOT_READY");
    assert_eq!(state, expected);
}

// ---- evaluation

#[given(regex = r#"^an? (\w+)-flag with key "(.*)" and a (?:fallback|default) value "(.*)"$"#)]
async fn flag(world: &mut World, kind: String, key: String, fallback: String) {
    let fallback = typed(&kind, &fallback);
    world.flag = (kind, key, Some(fallback));
}

#[given(regex = r#"^a context containing a key "(.*)", with type "(.*)" and with value "(.*)"$"#)]
async fn context_key(world: &mut World, key: String, kind: String, value: String) {
    let field: EvaluationContextFieldValue = match typed(&kind, &value) {
        Value::Bool(b) => b.into(),
        Value::Int(i) => i.into(),
        Value::Float(f) => f.into(),
        Value::String(s) => s.into(),
        other => EvaluationContextFieldValue::new_struct(other),
    };
    world.context.add_custom_field(key, field);
}

#[given(expr = "a context containing a key {string} with null value")]
async fn context_null(world: &mut World, key: String) {
    world
        .context
        .add_custom_field(key, EvaluationContextFieldValue::new_struct(serde_json::Value::Null));
}

#[given(expr = "a context containing a targeting key with value {string}")]
async fn targeting_key(world: &mut World, value: String) {
    world.context.targeting_key = Some(value);
}

#[given("an evaluation context with modifiable data")]
async fn modifiable(world: &mut World) {
    world.context = EvaluationContext::default().with_custom_field("email", "someone@example.com");
    world.original = Some(world.context.clone());
}

#[when("the flag was evaluated with details")]
#[when("the flag was evaluated with details using the evaluation options")]
async fn evaluate(world: &mut World) {
    world.evaluate().await;
}

// Every method of the SDK is async: there is nothing here that could block.
#[when("the flag was evaluated with details asynchronously")]
async fn evaluate_async(world: &mut World) {
    world.evaluate().await;
}

#[then("the evaluation should complete without blocking")]
async fn completed(world: &mut World) {
    world.answer();
}

#[then(regex = r#"^the resolved details value should be "(.*)"$"#)]
async fn value(world: &mut World, expected: String) {
    assert_eq!(world.answer().value, typed(&world.flag.0, &expected));
}

#[then(expr = "the reason should be {string}")]
async fn reason(world: &mut World, expected: String) {
    assert_eq!(world.answer().reason.as_ref().unwrap().to_string(), expected);
}

#[then(expr = "the error-code should be {string}")]
async fn code(world: &mut World, expected: String) {
    assert_eq!(world.answer().code, expected);
}

#[then(expr = "the variant should be {string}")]
async fn variant(world: &mut World, expected: String) {
    assert_eq!(world.answer().variant.as_deref(), Some(expected.as_str()));
}

#[then(expr = "the flag key should be {string}")]
async fn key(world: &mut World, expected: String) {
    assert_eq!(world.answer().flag_key, expected);
}

#[then("the error message should be empty")]
async fn no_message(world: &mut World) {
    assert_eq!(world.answer().message, "");
}

// The SDK returns errors as values: a panic would fail the step that evaluates.
#[then("no exception should have been thrown")]
async fn nothing_thrown(_: &mut World) {}

#[then("the resolved metadata is empty")]
async fn no_metadata(world: &mut World) {
    assert!(world.answer().metadata.is_empty(), "{:?}", world.answer().metadata);
}

fn rows(step: &gherkin::Step) -> Vec<Vec<String>> {
    step.table.as_ref().expect("a table").rows.clone()
}

#[then("the resolved metadata should contain")]
async fn metadata(world: &mut World, step: &gherkin::Step) {
    for row in rows(step).iter().skip(1) {
        let expected = match typed(&row[1], &row[2]) {
            Value::Bool(b) => FlagMetadataValue::Bool(b),
            Value::Int(i) => FlagMetadataValue::Int(i),
            Value::Float(f) => FlagMetadataValue::Float(f),
            Value::String(s) => FlagMetadataValue::String(s),
            other => panic!("no metadata {other:?}"),
        };
        assert_eq!(world.answer().metadata.get(&row[0]), Some(&expected), "{}", row[0]);
    }
}

#[then("the resolved object value should contain")]
async fn object_contains(world: &mut World, step: &gherkin::Step) {
    let fields = &world.answer().value.as_struct().unwrap().fields;
    for row in rows(step).iter().skip(1) {
        assert_eq!(fields.get(&row[0]), Some(&typed(&row[1], &row[2])), "{}", row[0]);
    }
}

#[then("the original evaluation context should remain unmodified")]
async fn unmodified(world: &mut World) {
    assert_eq!(Some(&world.context), world.original.as_ref());
}

// The details are owned by who asked for them: nobody else can change them.
#[then("the evaluation details should be immutable")]
async fn immutable(world: &mut World) {
    world.answer();
}

// ---- events, lifecycle

#[given(regex = r"^an? (ready|stale|error|change) event handler$")]
async fn handler(_: &mut World, _kind: String) {
    // Every event is noted from the moment of registration, and a handler that is added in a
    // state of an event runs at once.
}

async fn fired(world: &World, kind: &str) {
    let events = world.events.clone();
    until(|| events.lock().unwrap().get(kind).is_some_and(|list| !list.is_empty())).await;
}

#[then(
    regex = r"^the (ready|stale|error|change) event handler should have been executed(?: within \d+ms)?$"
)]
async fn executed(world: &mut World, kind: String) {
    fired(world, &kind).await;
}

#[when("a ready event was fired")]
async fn ready_fired(world: &mut World) {
    fired(world, "ready").await;
    world.events.lock().unwrap().remove("ready");
}

#[when("the connection is lost")]
async fn lost(world: &mut World) {
    world.edge.as_mut().unwrap().stop().await;
}

#[when("the connection is restored")]
async fn restored(world: &mut World) {
    world.events.lock().unwrap().remove("ready");
    world.edge.as_mut().unwrap().restart().await;
}

#[then(regex = r"^the client should be in (\w+) state$")]
async fn in_state(world: &mut World, state: String) {
    let provider = world.provider().clone();
    until(|| format!("{:?}", provider.state()).to_lowercase() == state).await;
}

#[when("the resolved value is remembered")]
async fn remember(world: &mut World) {
    world.remembered = Some(world.answer().value.clone());
}

#[when("the flag was modified")]
async fn modified(world: &mut World) {
    let mut flags = canonical_flags();
    let flag = &mut flags["changing-flag"];
    let other = flag["variants"]
        .as_object()
        .unwrap()
        .keys()
        .find(|v| flag["defaultVariant"] != **v)
        .unwrap()
        .clone();
    flag["defaultVariant"] = other.into();
    world.edge.as_ref().unwrap().change(flags);
}

#[then("the flag should be part of the event payload")]
async fn payload(world: &mut World) {
    let events = world.events.lock().unwrap();
    assert!(events["change"].last().unwrap().flags_changed.contains(&world.flag.1));
}

#[then("the resolved details value should have changed")]
async fn changed(world: &mut World) {
    assert_ne!(Some(&world.answer().value), world.remembered.as_ref());
}

#[when("the provider is shut down")]
async fn shut_down(world: &mut World) {
    let started = std::time::Instant::now();
    world.provider().shutdown().await;
    world.shutdown = started.elapsed();
}

#[when("the provider is initialized again")]
async fn again(world: &mut World) {
    world.provider().start().await.unwrap();
}

#[then(expr = "the shutdown should have completed within {int}ms")]
async fn within(world: &mut World, ms: u64) {
    assert!(world.shutdown <= Duration::from_millis(ms));
}

#[then("the provider metadata name should not be empty")]
async fn name(world: &mut World) {
    assert!(!world.provider().metadata().name.is_empty());
}

// ---- hooks

#[given("evaluation options containing specific hooks")]
async fn hook_options(world: &mut World) {
    let first = Recorder { name: "first", ..world.recorder.clone() };
    let second =
        Recorder { name: "second", order: world.recorder.order.clone(), ..Default::default() };
    world.options = Some(EvaluationOptions {
        hooks: vec![HookWrapper::new(first), HookWrapper::new(second)],
        ..Default::default()
    });
}

#[then("the specified hooks should execute during evaluation")]
async fn hooks_ran(world: &mut World) {
    let order = world.recorder.order.lock().unwrap();
    for name in ["first", "second"] {
        assert!(order.contains(&format!("{name}:before")), "{name} did not run");
    }
}

#[then("the hook order should be maintained")]
async fn hook_order(world: &mut World) {
    assert_eq!(
        *world.recorder.order.lock().unwrap(),
        [
            "first:before",
            "second:before",
            "second:after",
            "first:after",
            "second:finally",
            "first:finally"
        ]
    );
}

#[given("a client with added hook")]
async fn client_hook(world: &mut World) {
    let client = world.client.take().unwrap();
    world.client = Some(client.with_hook(world.recorder.clone()));
}

#[then(expr = "the {string} hook should have been executed")]
async fn stage_ran(world: &mut World, stage: String) {
    assert!(
        world.recorder.calls.lock().unwrap().contains_key(stage.as_str()),
        "{stage} did not run"
    );
}

#[then(regex = r#"^the "(.*)" hooks should be called with evaluation details$"#)]
async fn hook_details(world: &mut World, stages: String, step: &gherkin::Step) {
    let calls = world.recorder.calls.lock().unwrap();
    for stage in stages.split(", ") {
        let details =
            calls.get(stage).and_then(|s| s.details.as_ref()).expect("the stage did not run");
        for row in rows(step).iter().skip(1) {
            let (kind, name, expected) = (&row[0], row[1].as_str(), &row[2]);
            let expected = (expected != "null").then(|| typed(kind, expected));
            let actual = match name {
                "flag_key" => Some(Value::String(details.flag_key.clone())),
                "value" => Some(details.value.clone()),
                "variant" => details.variant.clone().map(Value::String),
                "reason" => details.reason.as_ref().map(|r| Value::String(r.to_string())),
                // The details of this SDK have no error code; only scenarios that expect none run.
                "error_code" => None,
                other => panic!("no field {other}"),
            };
            assert_eq!(actual, expected, "{stage}: {name}");
        }
    }
}

// ---- the deprecated evaluation.feature

fn kind_of(name: &str) -> String {
    name[..1].to_uppercase() + &name[1..]
}

#[when(
    regex = r#"^an? (boolean|string|integer|float) flag with key "(.*)" is evaluated with (details and )?default value "?(.*?)"?$"#
)]
async fn evaluate_old(
    world: &mut World,
    kind: String,
    key: String,
    _details: String,
    fallback: String,
) {
    let kind = kind_of(&kind);
    let fallback = typed(&kind, &fallback);
    world.flag = (kind, key, Some(fallback));
    world.evaluate().await;
}

#[then(regex = r#"^the resolved (boolean|string|integer|float) value should be "?(.*?)"?$"#)]
async fn old_value(world: &mut World, kind: String, expected: String) {
    assert_eq!(world.answer().value, typed(&kind, &expected));
}

#[when(
    regex = r"^an object flag with key (.*) is evaluated with (?:details and )?a null default value$"
)]
async fn old_object(world: &mut World, key: String) {
    world.flag = (
        "Object".into(),
        key.trim_matches('"').into(),
        Some(Value::Struct(StructValue::default())),
    );
    world.evaluate().await;
}

#[then(
    regex = r#"^the resolved object (?:details )?value should be contain fields "(\w+)", "(\w+)", and "(\w+)", with values "(.*)", "(.*)" and (\d+), respectively$"#
)]
async fn old_fields(
    world: &mut World,
    a: String,
    b: String,
    c: String,
    show: String,
    title: String,
    page: String,
) {
    let fields = &world.answer().value.as_struct().unwrap().fields;
    assert_eq!(fields[&a], Value::Bool(show == "true"));
    assert_eq!(fields[&b], Value::String(title));
    assert_eq!(fields[&c], Value::Int(page.parse().unwrap()));
}

#[then(
    regex = r#"^the resolved (boolean|string|integer|float) details value should be "?(.*?)"?, the variant should be "(.*)", and the reason should be "(.*)"$"#
)]
async fn old_details(
    world: &mut World,
    kind: String,
    expected: String,
    variant: String,
    reason: String,
) {
    let answer = world.answer();
    assert_eq!(answer.value, typed(&kind, &expected));
    assert_eq!(answer.variant, Some(variant));
    assert_eq!(answer.reason.as_ref().unwrap().to_string(), reason);
}

#[then(expr = "the variant should be {string}, and the reason should be {string}")]
async fn old_variant(world: &mut World, expected: String, reason: String) {
    assert_eq!(world.answer().variant, Some(expected));
    assert_eq!(world.answer().reason.as_ref().unwrap().to_string(), reason);
}

#[when(
    regex = r#"^context contains keys "fn", "ln", "age", "customer" with values "(.*)", "(.*)", (\d+), "(.*)"$"#
)]
async fn old_context(world: &mut World, first: String, last: String, age: i64, customer: String) {
    world.context = EvaluationContext::default()
        .with_custom_field("fn", first)
        .with_custom_field("ln", last)
        .with_custom_field("age", age)
        .with_custom_field("customer", customer);
}

#[when(expr = "a flag with key {string} is evaluated with default value {string}")]
async fn old_string(world: &mut World, key: String, fallback: String) {
    world.flag = ("String".into(), key, Some(Value::String(fallback)));
    world.evaluate().await;
}

#[then(expr = "the resolved string response should be {string}")]
async fn old_response(world: &mut World, expected: String) {
    assert_eq!(world.answer().value, Value::String(expected));
}

#[then(expr = "the resolved flag value is {string} when the context is empty")]
async fn old_empty(world: &mut World, expected: String) {
    world.context = EvaluationContext::default();
    world.evaluate().await;
    assert_eq!(world.answer().value, Value::String(expected));
}

#[when(
    expr = "a non-existent string flag with key {string} is evaluated with details and a fallback value {string}"
)]
async fn old_missing(world: &mut World, key: String, fallback: String) {
    world.flag = ("String".into(), key, Some(Value::String(fallback)));
    world.evaluate().await;
}

#[when(
    expr = "a string flag with key {string} is evaluated as an integer, with details and a fallback value {int}"
)]
async fn old_mismatch(world: &mut World, key: String, fallback: i64) {
    world.flag = ("Integer".into(), key, Some(Value::Int(fallback)));
    world.evaluate().await;
}

#[then(regex = r"^the default (?:string|integer) value should be returned$")]
async fn old_default(world: &mut World) {
    assert_eq!(Some(&world.answer().value), world.flag.2.as_ref());
}

#[then(
    regex = r#"^the reason should indicate an error and the error code should indicate .* with "(.*)"$"#
)]
async fn old_error(world: &mut World, code: String) {
    assert_eq!(world.answer().reason, Some(EvaluationReason::Error));
    assert_eq!(world.answer().code, code);
}

// ---- context merging

#[given("A table with levels of increasing precedence")]
async fn precedence(world: &mut World, step: &gherkin::Step) {
    world.precedence = rows(step).into_iter().map(|row| row[0].clone()).collect();
}

#[given(
    expr = "A context entry with key {string} and value {string} is added to the {string} level"
)]
async fn entry(world: &mut World, key: String, value: String, level: String) {
    world.levels.entry(level).or_default().push((key, value));
}

#[given(
    regex = r#"^Context entries for each level from API level down to the "(.*)" level, with key "(.*)" and value "(.*)"$"#
)]
async fn entries(world: &mut World, last: String, key: String, _value: String) {
    let upto = world.precedence.iter().position(|level| *level == last).unwrap();
    for level in world.precedence[..=upto].iter().cloned() {
        world.levels.entry(level.clone()).or_default().push((key.clone(), level));
    }
}

#[when("Some flag was evaluated")]
async fn some_flag(world: &mut World) {
    let context = |entries: &[(String, String)]| {
        entries.iter().fold(EvaluationContext::default(), |context, (k, v)| {
            context.with_custom_field(k.clone(), v.clone())
        })
    };
    if let Some(entries) = world.levels.get("API") {
        world.api.set_evaluation_context(context(entries)).await;
    }
    let mut client = world.client.take().unwrap();
    if let Some(entries) = world.levels.get("Client") {
        client.set_evaluation_context(context(entries));
    }
    if let Some(entries) = world.levels.get("Before Hooks") {
        client = client.with_hook(Adding(entries.clone()));
    }
    let invocation = world.levels.get("Invocation").map(|entries| context(entries));
    client.get_bool_value("boolean-flag", invocation.as_ref(), None).await.unwrap();
    world.client = Some(client);
}

#[then(expr = "The merged context contains an entry with key {string} and value {string}")]
#[then(expr = "the merged context contains an entry with key {string} and value {string}")]
async fn merged(world: &mut World, key: String, value: String) {
    let seen = world.seen.lock().unwrap();
    assert_eq!(
        seen.as_ref().unwrap().custom_fields.get(&key),
        Some(&EvaluationContextFieldValue::String(value))
    );
}

/// What the SDK cannot do at all.
fn excluded(feature: &gherkin::Feature, scenario: &gherkin::Scenario) -> bool {
    let tagged = |tag: &str| scenario.tags.iter().chain(&feature.tags).any(|t| t == tag);
    // The Rust SDK has no transaction context.
    tagged("transaction")
        // Its finally hooks are given neither the default value nor an error code.
        || (feature.name == "Evaluation details through hooks"
            && (scenario.name == "Flag not found" || scenario.name == "Type error"))
}

async fn run(
    name: &str,
    path: std::path::PathBuf,
    canonical: bool,
    expected: (usize, usize),
) -> bool {
    let (passed, skipped) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (counted, left_out) = (passed.clone(), skipped.clone());
    let writer = World::cucumber()
        .max_concurrent_scenarios(1)
        .fail_on_skipped()
        .before(move |_, _, scenario, world| {
            world.canonical = canonical;
            world.cache = scenario.tags.iter().any(|tag| tag == "reason-codes-cached");
            Box::pin(async {})
        })
        .after(move |_, _, _, event, world| {
            if matches!(event, cucumber::event::ScenarioFinished::StepPassed) {
                counted.fetch_add(1, Ordering::SeqCst);
            }
            Box::pin(async move {
                if let Some(world) = world
                    && let Some(provider) = &world.provider
                {
                    provider.shutdown().await;
                }
            })
        })
        .filter_run(path, move |feature, _, scenario| {
            let out = excluded(feature, scenario);
            if out {
                left_out.fetch_add(1, Ordering::SeqCst);
            }
            !out
        })
        .await;
    use cucumber::writer::Stats as _;
    let counts = (passed.load(Ordering::SeqCst), skipped.load(Ordering::SeqCst));
    println!("\n{name}: {} passed, {} left out", counts.0, counts.1);
    let ok = !writer.execution_has_failed() && writer.parsing_errors() == 0 && counts == expected;
    if !ok {
        eprintln!("{name}: expected {} passed and {} left out", expected.0, expected.1);
    }
    ok
}

/// The parser of Rust refuses the escape `\\"` in a cell of a table, which evaluation_v2.feature
/// has: the suite is copied with a plain quote, which is what the escape means to the steps.
fn readable(path: &str) -> std::path::PathBuf {
    let out = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("appendix-b");
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap();
    for entry in
        std::fs::read_dir(format!("{ASSETS}/{path}")).expect("the specification is missing")
    {
        let entry = entry.unwrap();
        if entry.path().extension().is_some_and(|extension| extension == "feature") {
            let text = std::fs::read_to_string(entry.path()).unwrap().replace("\\\"", "\"");
            std::fs::write(out.join(entry.file_name()), text).unwrap();
        }
    }
    out
}

#[tokio::main]
async fn main() {
    let appendix = run("Appendix B", readable("gherkin"), false, (110, 22)).await;
    let tck = format!("{ASSETS}/provider-tck/gherkin").into();
    let provider = run("Provider conformance", tck, true, (65, 0)).await;
    if !(appendix && provider) {
        std::process::exit(1);
    }
    // The line that scripts/test-rust.sh looks for in the output of each test program.
    println!("test result: ok. the conformance suites passed");
}
