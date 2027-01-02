//! The states, events and evaluations of the provider, with fakes for its parts
//! (docs/PROVIDERS.md, sections 4, 5 and 7).

mod common;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use biatec_feature_provider::{
    BiatecFeatureProvider, CopyOptions, ErrorCode, EventKind, Options, ProviderState,
    TelemetryHook, TrackingDetails, detailed, shutdown,
};
use common::*;
use open_feature::provider::{FeatureProvider, ProviderStatus};
use open_feature::{
    EvaluationContext, EvaluationErrorCode, EvaluationOptions, EvaluationReason, FlagMetadataValue,
    HookWrapper, OpenFeature, StructValue, Value,
};
use serde_json::json;

use EventKind::{ConfigurationChanged, Error, Ready, Stale};

fn context() -> EvaluationContext {
    EvaluationContext::default().with_targeting_key("user-1")
}

async fn boolean(
    provider: &BiatecFeatureProvider,
    flag: &str,
) -> Result<bool, EvaluationErrorCode> {
    provider
        .resolve_bool_value(flag, &context())
        .await
        .map(|details| details.value)
        .map_err(|error| error.code)
}

#[tokio::test]
async fn starts_when_the_edge_sends_flags() {
    let h = harness();
    assert_eq!(h.provider.state(), ProviderState::NotReady);
    assert_eq!(h.provider.status(), ProviderStatus::NotReady);
    assert_eq!(boolean(&h.provider, "on").await, Err(EvaluationErrorCode::ProviderNotReady));
    h.ready(flags()).await;
    assert_eq!(h.kinds(), [Ready]);
    assert_eq!(h.provider.state(), ProviderState::Ready);
    assert_eq!(h.provider.status(), ProviderStatus::Ready);
    assert_eq!(boolean(&h.provider, "on").await, Ok(true));
    // A start of a provider that runs answers the same, and opens nothing.
    h.provider.start().await.unwrap();
    assert_eq!(h.source.started.load(Ordering::SeqCst), 1);
    assert_eq!(h.provider.metadata().name, "Biatec Feature");
    assert!(format!("{:?}", h.provider).contains("Ready"));
}

#[tokio::test]
async fn fails_without_edge_and_copy_and_recovers() {
    let h = harness();
    let start = h.provider.start();
    let failing = async {
        h.source.watched().await;
        h.source.unreachable();
    };
    let (result, ()) = tokio::join!(start, failing);
    let error = result.unwrap_err();
    assert_eq!(error.code, ErrorCode::General);
    assert_eq!(error.to_string(), "the edge cannot be reached within 200 ms");
    assert_eq!(h.kinds(), [Error]);
    assert_eq!(h.events.lock().unwrap()[0].error_code, Some(ErrorCode::General));
    assert_eq!(h.provider.state(), ProviderState::Error);
    assert_eq!(h.provider.status(), ProviderStatus::Error);
    assert_eq!(boolean(&h.provider, "on").await, Err(EvaluationErrorCode::FlagNotFound));
    // Further failures say nothing more.
    h.source.unreachable();
    h.source.snapshot(flags());
    assert_eq!(h.kinds(), [Error, Ready, ConfigurationChanged]);
    assert_eq!(h.events.lock().unwrap()[2].flags_changed, ["on", "text"]);
    assert_eq!(boolean(&h.provider, "on").await, Ok(true));
}

#[tokio::test]
async fn starts_from_the_copy_at_once_and_says_it_is_stale() {
    let h = harness_with(Some(FakeStore::holding(flags(), 1)), |options| {
        options.connect_timeout = Duration::from_secs(60);
    });
    let (result, ()) = tokio::join!(h.provider.start(), async {
        h.source.watched().await;
        h.source.unreachable();
    });
    result.unwrap();
    assert_eq!(h.kinds(), [Ready, Stale]);
    assert_eq!(h.provider.state(), ProviderState::Stale);
    assert_eq!(h.provider.status(), ProviderStatus::STALE);
    assert_eq!(boolean(&h.provider, "on").await, Ok(true));
    // The edge answers: ready again, the changes are said, and the copy is written.
    let mut changed = flags();
    changed["on"]["defaultVariant"] = "off".into();
    h.source.snapshot(changed);
    assert_eq!(h.kinds(), [Ready, Stale, Ready, ConfigurationChanged]);
    assert_eq!(h.events.lock().unwrap()[3].flags_changed, ["on"]);
    assert_eq!(boolean(&h.provider, "on").await, Ok(false));
    until(|| h.store.writes() == 1).await;
}

#[tokio::test]
async fn looks_at_the_copy_after_the_time_of_connecting() {
    let h = harness_with(Some(FakeStore::holding(flags(), 1)), |_| ());
    h.provider.start().await.unwrap();
    assert_eq!(h.provider.state(), ProviderState::Stale);
    assert_eq!(h.store.reads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn reads_the_copy_once_more_when_the_early_read_gave_nothing() {
    let h = harness_with(Some(FakeStore::default()), |_| ());
    let (result, ()) = tokio::join!(h.provider.start(), async {
        h.source.watched().await;
        h.source.unreachable();
        h.source.unreachable();
    });
    assert_eq!(
        result.unwrap_err().message,
        "the edge cannot be reached within 200 ms, and there is no usable copy of the flags"
    );
    assert_eq!(h.store.reads.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn does_not_use_a_copy_that_is_too_old_from_the_future_or_unreadable() {
    let now = 1_798_900_000_000;
    for (saved_at, usable) in [
        (now - 3_600_001, false),
        (now - 3_600_000, true),
        (now + 60_000, true),
        (now + 60_001, false),
    ] {
        let h = harness_with(Some(FakeStore::holding(flags(), saved_at)), |options| {
            let mut copy = CopyOptions::directory("unused");
            copy.max_age = Some(Duration::from_secs(3600));
            options.copy = Some(copy);
        });
        assert_eq!(h.provider.start().await.is_ok(), usable, "{saved_at}");
    }
    let store = FakeStore::holding(flags(), 1);
    store.saved.lock().unwrap().as_mut().unwrap().snapshot.flags = "no".into();
    let h = harness_with(Some(store), |_| ());
    assert!(h.provider.start().await.is_err());
}

#[tokio::test]
async fn a_refusal_fails_the_start_and_deletes_the_copy() {
    let h = harness_with(Some(FakeStore::holding(flags(), 1)), |options| {
        options.connect_timeout = Duration::from_secs(60);
    });
    let (result, ()) = tokio::join!(h.provider.start(), async {
        h.source.watched().await;
        h.source.refused(false);
    });
    let error = result.unwrap_err();
    assert_eq!(error.code, ErrorCode::General);
    assert_eq!(error.message, "the edge refuses this key: the key is not valid");
    assert_eq!(h.kinds(), [Error]);
    assert_eq!(h.provider.state(), ProviderState::Error);
    until(|| h.store.cleared.load(Ordering::SeqCst) == 1).await;
    assert_eq!(boolean(&h.provider, "on").await, Err(EvaluationErrorCode::FlagNotFound));
    // The key may be accepted later.
    h.source.snapshot(flags());
    assert_eq!(boolean(&h.provider, "on").await, Ok(true));
}

#[tokio::test]
async fn a_refusal_while_running_drops_the_flags() {
    let h = harness_with(Some(FakeStore::default()), |_| ());
    h.ready(flags()).await;
    h.source.unreachable();
    h.source.unreachable();
    assert_eq!(h.kinds(), [Ready, Stale]);
    assert_eq!(boolean(&h.provider, "on").await, Ok(true), "the flags stay while stale");
    h.source.refused(false);
    h.source.refused(false);
    h.source.unreachable();
    assert_eq!(h.kinds(), [Ready, Stale, Error]);
    assert_eq!(boolean(&h.provider, "on").await, Err(EvaluationErrorCode::FlagNotFound));
    until(|| h.store.cleared.load(Ordering::SeqCst) >= 1).await;
}

#[tokio::test]
async fn settings_that_cannot_be_used_are_fatal_for_good() {
    let h = harness();
    let (result, ()) = tokio::join!(h.provider.start(), async {
        h.source.watched().await;
        h.source.refused(true);
    });
    assert_eq!(result.unwrap_err().code, ErrorCode::ProviderFatal);
    assert_eq!(h.provider.state(), ProviderState::Fatal);
    assert_eq!(h.provider.status(), ProviderStatus::Error);
    assert_eq!(h.source.watching.load(Ordering::SeqCst), 0);
    h.source.snapshot(flags());
    h.source.unreachable();
    assert_eq!(h.kinds(), [Error]);
    assert_eq!(h.events.lock().unwrap()[0].error_code, Some(ErrorCode::ProviderFatal));
    assert_eq!(
        boolean(&h.provider, "on").await,
        Err(EvaluationErrorCode::General("PROVIDER_FATAL".into()))
    );

    // Also while it runs.
    let h = harness();
    h.ready(flags()).await;
    h.source.refused(true);
    assert_eq!(h.kinds(), [Ready, Error]);
    assert_eq!(h.provider.state(), ProviderState::Fatal);

    // And with a source that says so at once, as the one of gRPC does.
    let mut options = Options::new("127.0.0.1:1", "a\nkey");
    options.connect_timeout = Duration::from_secs(60);
    let provider = BiatecFeatureProvider::new(options).unwrap();
    assert_eq!(provider.start().await.unwrap_err().code, ErrorCode::ProviderFatal);
}

#[tokio::test]
async fn flags_that_cannot_be_read_are_ignored() {
    let h = harness();
    h.ready(flags()).await;
    for text in ["no", "{}", r#"{"flags":[]}"#] {
        h.source.text(text, None);
    }
    assert_eq!(h.kinds(), [Ready]);
    assert_eq!(boolean(&h.provider, "on").await, Ok(true));
}

#[tokio::test]
async fn shutdown_leaves_the_provider_as_new() {
    let h = harness_with(Some(FakeStore::default()), |options| {
        options.cache = Some(10);
    });
    h.provider.shutdown().await;
    h.ready(flags()).await;
    h.provider.shutdown().await;
    h.provider.shutdown().await;
    assert_eq!(h.provider.state(), ProviderState::NotReady);
    assert_eq!(h.source.watching.load(Ordering::SeqCst), 0);
    assert_eq!(h.collector.closed.load(Ordering::SeqCst), 1);
    assert_eq!(h.store.closed.load(Ordering::SeqCst), 1);
    assert_eq!(h.store.writes(), 1);
    assert_eq!(boolean(&h.provider, "on").await, Err(EvaluationErrorCode::ProviderNotReady));
    // The old run is not heard any more.
    h.source.snapshot(flags());
    assert_eq!(h.provider.state(), ProviderState::NotReady);
    h.ready(flags()).await;
    assert_eq!(h.source.started.load(Ordering::SeqCst), 2);
    assert_eq!(h.provider.state(), ProviderState::Ready);
    assert_eq!(boolean(&h.provider, "on").await, Ok(true));
}

#[tokio::test]
async fn shutdown_while_starting_fails_the_start() {
    let h = harness_with(None, |options| options.connect_timeout = Duration::from_secs(60));
    let (result, ()) = tokio::join!(h.provider.start(), async {
        h.source.watched().await;
        h.provider.shutdown().await;
    });
    assert_eq!(result.unwrap_err().message, "the provider was closed");
    assert_eq!(h.kinds(), [Error]);
    assert_eq!(h.provider.state(), ProviderState::NotReady);
}

#[tokio::test]
async fn shutdown_does_not_wait_longer_than_the_time_limit() {
    let h = harness_with(Some(FakeStore::default()), |options| {
        options.close_timeout = Duration::from_millis(50);
    });
    h.store.slow_ms.store(400, Ordering::SeqCst);
    h.collector.slow_ms.store(400, Ordering::SeqCst);
    h.ready(flags()).await;
    let started = std::time::Instant::now();
    h.provider.shutdown().await;
    assert!(started.elapsed() < Duration::from_millis(350));
    // The write goes on, and the store is closed after it. A new run writes after it.
    h.store.slow_ms.store(0, Ordering::SeqCst);
    let mut changed = flags();
    changed["on"]["defaultVariant"] = "off".into();
    h.ready(changed.clone()).await;
    until(|| h.store.writes() == 2).await;
    assert_eq!(h.store.writes.lock().unwrap()[1].flags, document(changed));
    assert_eq!(h.store.closed.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn writes_the_copy_when_it_differs_and_keeps_only_the_latest_waiting() {
    let h = harness_with(Some(FakeStore::default()), |_| ());
    h.store.slow_ms.store(100, Ordering::SeqCst);
    h.ready(flags()).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    for variant in ["off", "on", "off"] {
        let mut changed = flags();
        changed["on"]["defaultVariant"] = variant.into();
        h.source.snapshot(changed.clone());
        h.source.snapshot(changed);
    }
    until(|| h.store.writes() == 2).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(h.store.writes(), 2);
    // A write that failed is tried again with the next snapshot, also the same one.
    h.store.slow_ms.store(0, Ordering::SeqCst);
    h.store.failing.store(true, Ordering::SeqCst);
    h.source.snapshot(flags());
    tokio::time::sleep(Duration::from_millis(50)).await;
    h.store.failing.store(false, Ordering::SeqCst);
    h.source.snapshot(flags());
    until(|| h.store.writes() == 3).await;
}

#[tokio::test(start_paused = true)]
async fn writes_the_copy_again_while_ready() {
    let h = harness_with(Some(FakeStore::default()), |options| {
        let mut copy = CopyOptions::directory("unused");
        copy.refresh = Some(Duration::from_secs(10));
        options.copy = Some(copy);
    });
    h.provider.on(Ready, |_| ());
    let (result, ()) = tokio::join!(h.provider.start(), async {
        tokio::task::yield_now().await;
        h.source.snapshot(flags());
    });
    result.unwrap();
    tokio::time::sleep(Duration::from_secs(25)).await;
    assert_eq!(h.store.writes(), 3);
    h.source.unreachable();
    tokio::time::sleep(Duration::from_secs(25)).await;
    assert_eq!(h.store.writes(), 3, "not while the edge is away");
}

#[tokio::test]
async fn handlers_run_for_a_state_that_is_there_and_survive_panics() {
    let h = harness();
    let seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = {
        let seen = seen.clone();
        move |_: &biatec_feature_provider::ProviderEvent| {
            seen.fetch_add(1, Ordering::SeqCst);
        }
    };
    h.provider.on(Ready, |_| panic!("a handler of the application"));
    let id = h.provider.on(Ready, count.clone());
    h.ready(flags()).await;
    assert_eq!(seen.load(Ordering::SeqCst), 1);
    h.provider.on(Ready, count.clone());
    assert_eq!(seen.load(Ordering::SeqCst), 2);
    h.provider.remove_handler(id);
    h.source.unreachable();
    h.provider.on(Stale, count.clone());
    assert_eq!(seen.load(Ordering::SeqCst), 3);
    h.source.refused(false);
    h.provider.on(Error, count.clone());
    h.provider.on(ConfigurationChanged, count.clone());
    assert_eq!(seen.load(Ordering::SeqCst), 4);
    h.source.refused(true);
    h.provider.on(Error, count);
    assert_eq!(seen.load(Ordering::SeqCst), 6, "the handler of before, and the new one");
}

fn typed_flags() -> serde_json::Value {
    let one = |value: serde_json::Value| json!({ "state": "ENABLED", "variants": { "v": value }, "defaultVariant": "v" });
    json!({
        "whole": one(json!(2.0)),
        "fraction": one(json!(2.5)),
        "int": one(json!(3)),
        "big": one(json!(u64::MAX)),
        "text": one(json!("x")),
        "object": one(json!({ "a": 1, "b": null, "c": [1.5, "x", true, { "d": 2 }] })),
        "nulls": one(json!({ "list": [null] })),
        "list": one(json!([1])),
        "off": { "state": "DISABLED", "variants": { "v": true }, "defaultVariant": "v" },
        "none": { "state": "ENABLED", "variants": { "v": true } },
        "meta": { "state": "ENABLED", "variants": { "v": true }, "defaultVariant": "v",
                  "metadata": { "flagSetId": "shop", "n": 1, "f": 1.5, "b": true } },
        "broken": { "state": "ENABLED", "variants": { "v": true }, "targeting": { "nothing": [] } },
        "unknownVariant": { "state": "ENABLED", "variants": { "v": true }, "targeting": { "if": [true, "w"] } },
    })
}

#[tokio::test]
async fn keeps_integers_and_floats_apart_and_never_answers_another_type() {
    let h = harness();
    h.ready(typed_flags()).await;
    let p = &h.provider;
    let c = context();
    assert_eq!(p.resolve_int_value("whole", &c).await.unwrap().value, 2);
    assert_eq!(p.resolve_float_value("int", &c).await.unwrap().value, 3.0);
    assert_eq!(p.resolve_float_value("fraction", &c).await.unwrap().value, 2.5);
    assert_eq!(p.resolve_string_value("text", &c).await.unwrap().value, "x");
    let mismatch = EvaluationErrorCode::TypeMismatch;
    for flag in ["fraction", "big", "text"] {
        assert_eq!(p.resolve_int_value(flag, &c).await.unwrap_err().code, mismatch, "{flag}");
    }
    assert_eq!(p.resolve_bool_value("int", &c).await.unwrap_err().code, mismatch);
    assert_eq!(p.resolve_string_value("int", &c).await.unwrap_err().code, mismatch);
    assert_eq!(p.resolve_struct_value("list", &c).await.unwrap_err().code, mismatch);
    assert_eq!(p.resolve_struct_value("nulls", &c).await.unwrap_err().code, mismatch);
    // The values of the SDK have no null: such a member is left out.
    let object = p.resolve_struct_value("object", &c).await.unwrap().value;
    let mut inner = StructValue::default();
    inner.add_field("d", Value::Int(2));
    let mut expected = StructValue::default();
    expected.add_field("a", Value::Int(1));
    expected.add_field(
        "c",
        Value::Array(vec![
            Value::Float(1.5),
            Value::String("x".into()),
            Value::Bool(true),
            Value::Struct(inner),
        ]),
    );
    assert_eq!(object, expected);

    for (flag, code) in [
        ("missing", EvaluationErrorCode::FlagNotFound),
        ("broken", EvaluationErrorCode::ParseError),
        ("unknownVariant", EvaluationErrorCode::General("GENERAL".into())),
        ("off", EvaluationErrorCode::General("DISABLED".into())),
        ("none", EvaluationErrorCode::General("DEFAULT".into())),
    ] {
        assert_eq!(boolean(p, flag).await, Err(code), "{flag}");
    }
    let meta = p.resolve_bool_value("meta", &c).await.unwrap().flag_metadata.unwrap().values;
    assert_eq!(meta["flagSetId"], FlagMetadataValue::String("shop".into()));
    assert_eq!(meta["n"], FlagMetadataValue::Int(1));
    assert_eq!(meta["f"], FlagMetadataValue::Float(1.5));
    assert_eq!(meta["b"], FlagMetadataValue::Bool(true));
    assert!(matches!(&meta["version"], FlagMetadataValue::String(v) if v.len() == 16));
}

#[tokio::test]
async fn gives_the_default_of_the_application_with_its_reason() {
    let mut api = OpenFeature::default();
    let h = harness();
    h.ready(typed_flags()).await;
    api.set_provider(h.provider.clone()).await;
    let client = api.create_client();
    for (flag, reason, failed) in [
        ("off", EvaluationReason::Disabled, false),
        ("none", EvaluationReason::Default, false),
        ("missing", EvaluationReason::Error, true),
        ("meta", EvaluationReason::Static, false),
    ] {
        let result = client.get_bool_details(flag, None, None).await;
        let answer = detailed(flag, false, result);
        assert_eq!(answer.details.reason, Some(reason), "{flag}");
        assert_eq!(answer.error.is_some(), failed, "{flag}");
        assert_eq!(answer.details.value, flag == "meta", "{flag}");
        assert_eq!(answer.details.flag_key, flag);
    }
}

#[tokio::test]
async fn adds_the_values_of_the_edge_and_the_time() {
    let h = harness();
    h.ready(json!({})).await;
    let flags = json!({
        "region": { "state": "ENABLED", "variants": { "yes": true, "no": false }, "defaultVariant": "no",
                    "targeting": { "if": [{ "==": [{ "var": "region" }, "eu"] }, "yes", "no"] } },
        "time": { "state": "ENABLED", "variants": { "yes": true, "no": false }, "defaultVariant": "no",
                  "targeting": { "if": [{ "==": [{ "var": "$flagd.timestamp" }, 1798900000] }, "yes", "no"] } },
        "date": { "state": "ENABLED", "variants": { "yes": true, "no": false }, "defaultVariant": "no",
                  "targeting": { "if": [{ "==": [{ "var": "at" }, "1970-01-01T00:00:00.000Z"] }, "yes", "no"] } },
    });
    h.source.text(&document(flags), Some(json!({ "region": "eu" })));
    let mut api = OpenFeature::default();
    api.set_provider(h.provider.clone()).await;
    let client = api.create_client();
    let context = context()
        .with_custom_field("region", "us")
        .with_custom_field("at", time::OffsetDateTime::UNIX_EPOCH);
    for flag in ["region", "time", "date"] {
        // Through the SDK with the hook of the provider, and without it.
        assert!(client.get_bool_value(flag, Some(&context), None).await.unwrap(), "{flag}");
        assert!(h.provider.resolve_bool_value(flag, &context).await.unwrap().value, "{flag}");
    }
}

#[tokio::test]
async fn caches_what_cannot_change_until_the_flags_do() {
    let h = harness_with(None, |options| options.cache = Some(Options::DEFAULT_CACHE_SIZE));
    let mut all = flags();
    all["time"] = json!({ "state": "ENABLED", "variants": { "v": true }, "defaultVariant": "v",
                          "targeting": { "if": [{ ">": [{ "var": "$flagd.timestamp" }, 0] }, "v"] } });
    all["off"] = json!({ "state": "DISABLED", "variants": { "v": true }, "defaultVariant": "v" });
    h.ready(all.clone()).await;
    let reason = async |flag: &str, context: &EvaluationContext| {
        h.provider.resolve_bool_value(flag, context).await.unwrap().reason.unwrap()
    };
    let c = context();
    assert_eq!(reason("on", &c).await, EvaluationReason::Static);
    let cached = h.provider.resolve_bool_value("on", &c).await.unwrap();
    assert_eq!(
        (cached.reason, cached.variant.as_deref(), cached.value),
        (Some(EvaluationReason::Cached), Some("on"), true)
    );
    // Another context, or another type, is another entry.
    assert_eq!(reason("on", &c.clone().with_custom_field("a", 1)).await, EvaluationReason::Static);
    assert_eq!(
        h.provider.resolve_string_value("text", &c).await.unwrap().reason,
        Some(EvaluationReason::Static)
    );
    assert_eq!(
        h.provider.resolve_string_value("text", &c).await.unwrap().reason,
        Some(EvaluationReason::Cached)
    );
    for _ in 0..2 {
        assert_eq!(reason("time", &c).await, EvaluationReason::TargetingMatch);
        assert_eq!(
            boolean(&h.provider, "off").await,
            Err(EvaluationErrorCode::General("DISABLED".into()))
        );
        assert_eq!(boolean(&h.provider, "missing").await, Err(EvaluationErrorCode::FlagNotFound));
        // A context that JSON cannot hold is not cached.
        assert_eq!(
            reason("on", &c.clone().with_custom_field("f", f64::NAN)).await,
            EvaluationReason::Static
        );
    }
    h.source.snapshot(all);
    assert_eq!(reason("on", &c).await, EvaluationReason::Static);
}

#[tokio::test]
async fn reports_exposures_and_tracked_events() {
    let h = harness();
    let variant = |metadata: serde_json::Value| json!({ "state": "ENABLED", "variants": { "v": true }, "defaultVariant": "v", "metadata": metadata });
    h.ready(json!({
        "in": variant(json!({ "biatecExposure": true, "biatecMeasurement": "m" })),
        "decided": variant(json!({ "experiment": "e" })),
        "plain": variant(json!({})),
    }))
    .await;
    let mut api = OpenFeature::default();
    api.set_provider(h.provider.clone()).await;
    let client = api.create_client();
    for flag in ["in", "decided", "plain"] {
        client.get_bool_value(flag, Some(&context()), None).await.unwrap();
        // Nobody to report without a targeting key, or with a context that cannot be written.
        client.get_bool_value(flag, None, None).await.unwrap();
    }
    client
        .get_bool_value("in", Some(&context().with_custom_field("f", f64::NAN)), None)
        .await
        .unwrap();
    let exposures = h.collector.exposures.lock().unwrap().clone();
    assert_eq!(exposures.len(), 2);
    assert_eq!((exposures[0].flag.as_str(), exposures[0].variant.as_str()), ("in", "v"));
    assert_eq!(exposures[0].measurement.as_deref(), Some("m"));
    assert_eq!(exposures[0].context["targetingKey"], "user-1");
    assert_eq!(exposures[1].experiment.as_deref(), Some("e"));

    let details = TrackingDetails::default().with_value(49.9).with_field("currency", "EUR");
    h.provider.track("purchase", &context(), Some(&details));
    h.provider.track("visit", &context(), None);
    h.provider.track("nobody", &EvaluationContext::default(), None);
    let tracked = h.collector.tracked.lock().unwrap().clone();
    assert_eq!(tracked.len(), 2);
    assert_eq!(tracked[0], ("purchase".into(), "user-1".into(), details));
    assert_eq!(tracked[1].2, TrackingDetails::default());
}

#[tokio::test]
async fn without_an_address_for_events_nothing_is_sent() {
    let source = Arc::new(FakeSource::default());
    let parts =
        biatec_feature_provider::Parts { source: Some(source.clone()), ..Default::default() };
    let provider = BiatecFeatureProvider::with_parts(Options::new("", "k"), parts).unwrap();
    let (result, ()) = tokio::join!(provider.start(), async {
        source.watched().await;
        source.snapshot(json!({ "in": { "state": "ENABLED", "variants": { "v": true },
            "defaultVariant": "v", "metadata": { "biatecExposure": true } } }));
    });
    result.unwrap();
    let mut api = OpenFeature::default();
    api.set_provider(provider.clone()).await;
    assert!(api.create_client().get_bool_value("in", Some(&context()), None).await.unwrap());
    provider.track("purchase", &context(), None);
    assert!(BiatecFeatureProvider::new(Options::new("", "k")).is_err());
}

#[tokio::test]
async fn telemetry_says_each_evaluation_once() {
    let h = harness();
    h.ready(typed_flags()).await;
    let mut api = OpenFeature::default();
    api.set_provider(h.provider.clone()).await;
    let client = api.create_client();
    let events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let attributes = async |flag: &str, hook: TelemetryHook| {
        let options =
            EvaluationOptions { hooks: vec![HookWrapper::new(hook)], ..Default::default() };
        let _ = client.get_bool_details(flag, Some(&context()), Some(&options)).await;
        let mut events = events.lock().unwrap();
        let events: &mut Vec<biatec_feature_provider::TelemetryEvent> = &mut events;
        assert_eq!(events.len(), 1, "{flag}");
        let event = events.pop().unwrap();
        assert_eq!(event.name, "feature_flag.evaluation");
        event.attributes.into_iter().collect::<std::collections::HashMap<_, _>>()
    };
    let hook = || {
        let events = events.clone();
        TelemetryHook::new(move |event| events.lock().unwrap().push(event))
    };
    let all = attributes("meta", hook()).await;
    let text = |s: &str| Value::String(s.into());
    assert_eq!(all["feature_flag.key"], text("meta"));
    assert_eq!(all["feature_flag.provider.name"], text("Biatec Feature"));
    assert_eq!(all["feature_flag.context.id"], text("user-1"));
    assert_eq!(all["feature_flag.result.reason"], text("static"));
    assert_eq!(all["feature_flag.result.variant"], text("v"));
    assert_eq!(all["feature_flag.result.value"], Value::Bool(true));
    assert_eq!(all["feature_flag.set.id"], text("shop"));
    assert!(all.contains_key("feature_flag.version"));
    let less = attributes("meta", hook().without_value().without_context_id()).await;
    assert!(
        !less.contains_key("feature_flag.result.value")
            && !less.contains_key("feature_flag.context.id")
    );
    let failed = attributes("missing", hook()).await;
    assert_eq!(failed["error.type"], text("flag_not_found"));
    assert_eq!(failed["feature_flag.result.reason"], text("error"));
    assert!(failed.contains_key("error.message"));
    let off = attributes("off", hook()).await;
    assert_eq!(off["feature_flag.result.reason"], text("disabled"));
    assert!(!off.contains_key("error.type"));
}

#[tokio::test]
async fn the_shutdown_of_the_api_resets_it_and_keeps_clients_working() {
    let h = harness();
    h.ready(flags()).await;
    let mut api = OpenFeature::default();
    api.set_provider(h.provider.clone()).await;
    api.set_evaluation_context(context()).await;
    let client = api.create_client();
    let named = api.create_named_client("domain");
    shutdown(&mut api).await;
    assert!(client.get_bool_value("on", None, None).await.is_err());
    assert!(named.get_bool_value("on", None, None).await.is_err());
    assert_eq!(api.provider_metadata().await.name, "No-op Provider");
    h.provider.shutdown().await;
}

/// The vectors that the engine of the edge runs too (section 5 of the contract), through the
/// provider.
#[tokio::test]
async fn gives_the_reasons_of_the_shared_vectors() {
    let doc: serde_json::Value =
        serde_json::from_str(include_str!("../../engine/tests/reasons-vectors.json")).unwrap();
    let h = harness();
    h.ready(json!({})).await;
    h.source.text(&doc["definition"].to_string(), None);
    for case in doc["cases"].as_array().unwrap() {
        let mut context = EvaluationContext::default();
        for (key, value) in case["context"].as_object().unwrap() {
            let value = value.as_str().unwrap();
            if key == "targetingKey" {
                context = context.with_targeting_key(value);
            } else {
                context.add_custom_field(key, value);
            }
        }
        let flag = case["flag"].as_str().unwrap();
        let expect = &case["expect"];
        match h.provider.resolve_string_value(flag, &context).await {
            Ok(details) => {
                let reason = match details.reason.unwrap() {
                    EvaluationReason::Static => "STATIC",
                    EvaluationReason::Split => "SPLIT",
                    EvaluationReason::TargetingMatch => "TARGETING_MATCH",
                    EvaluationReason::Default => "DEFAULT",
                    other => panic!("{flag}: {other:?}"),
                };
                let actual = json!({
                    "value": details.value, "variant": details.variant, "reason": reason,
                });
                assert_eq!(&actual, expect, "{flag} {}", case["context"]);
            }
            // Without a value the SDK of Rust has only an error to answer with.
            Err(error) => {
                assert!(expect["value"].is_null(), "{flag}: {error:?}");
                let reason = expect["reason"].as_str().unwrap();
                assert_eq!(error.code, EvaluationErrorCode::General(reason.into()), "{flag}");
            }
        }
    }
}

#[tokio::test]
async fn a_refused_start_answers_when_the_copy_is_deleted() {
    let h = harness_with(Some(FakeStore::holding(flags(), 1)), |_| ());
    h.store.slow_clear_ms.store(100, Ordering::SeqCst);
    let (result, ()) = tokio::join!(h.provider.start(), async {
        h.source.watched().await;
        h.source.refused(false);
    });
    assert!(result.is_err());
    assert_eq!(h.store.cleared.load(Ordering::SeqCst), 1);
    assert!(h.store.saved.lock().unwrap().is_none());
    assert_eq!(h.kinds(), [Error]);
    h.provider.shutdown().await;

    // A store that does not answer does not keep the start for ever.
    let h = harness_with(Some(FakeStore::holding(flags(), 1)), |options| {
        options.close_timeout = Duration::from_millis(100);
    });
    h.store.slow_clear_ms.store(600_000, Ordering::SeqCst);
    let (result, ()) = tokio::join!(h.provider.start(), async {
        h.source.watched().await;
        h.source.refused(false);
    });
    assert!(result.is_err());
    assert_eq!(h.store.cleared.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_start_after_a_failed_one_is_a_new_attempt() {
    let h = harness();
    let (first, ()) = tokio::join!(h.provider.start(), async {
        h.source.watched().await;
        h.source.refused(false);
    });
    assert!(first.is_err());
    let (second, ()) = tokio::join!(h.provider.start(), async {
        until(|| h.source.started.load(Ordering::SeqCst) == 2).await;
        h.source.snapshot(flags());
    });
    assert_eq!(second, Ok(()));
    assert_eq!(h.source.watching.load(Ordering::SeqCst), 1);

    // The flags arrived by themselves: the failure of the start is over.
    let h = harness();
    let (first, ()) = tokio::join!(h.provider.start(), async {
        h.source.watched().await;
        h.source.refused(false);
    });
    assert!(first.is_err());
    h.source.snapshot(flags());
    assert_eq!(h.provider.start().await, Ok(()));
    assert_eq!(h.source.started.load(Ordering::SeqCst), 1);
}
