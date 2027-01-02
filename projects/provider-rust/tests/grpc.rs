//! The sync protocol (docs/PROVIDERS.md, section 3), against an edge that speaks it.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use biatec_feature_provider::{
    BiatecFeatureProvider, EventKind, Failure, FlagSource, GrpcSource, ProviderState, Snapshot,
    SourceListener, Tls,
};
use common::*;
use open_feature::EvaluationContext;
use open_feature::provider::FeatureProvider;
use serde_json::json;

#[derive(Default)]
struct Heard {
    snapshots: Mutex<Vec<Snapshot>>,
    failures: Mutex<Vec<Failure>>,
}

impl SourceListener for Heard {
    fn snapshot(&self, snapshot: Snapshot) {
        self.snapshots.lock().unwrap().push(snapshot);
    }

    fn failure(&self, failure: Failure) {
        self.failures.lock().unwrap().push(failure);
    }
}

#[tokio::test]
async fn sends_the_key_and_the_selector_and_reads_the_context() {
    let edge = Edge::start(Some(flags())).await;
    edge.serve(|serving| serving.context = Some(json!({ "region": "eu", "n": 2, "list": [1] })));
    let mut options = edge.options();
    options.key = " server-key\n".into();
    options.project = Some("shop".into());
    let heard = Arc::new(Heard::default());
    let watch = GrpcSource::new(&options).watch(heard.clone());
    until(|| !heard.snapshots.lock().unwrap().is_empty()).await;
    let snapshot = heard.snapshots.lock().unwrap()[0].clone();
    assert_eq!(snapshot.flags, document(flags()));
    assert_eq!(json!(snapshot.context), json!({ "region": "eu", "n": 2, "list": [1] }));
    assert_eq!(edge.seen()[0]["authorization"], "Bearer server-key");
    assert_eq!(edge.seen()[0]["flagd-selector"], "flagSetId=shop");
    drop(watch);
}

#[tokio::test]
async fn follows_changes_outages_and_refusals() {
    let mut edge = Edge::start(Some(flags())).await;
    let provider = edge.provider();
    let events = record(&provider);
    provider.start().await.unwrap();
    assert_eq!(edge.seen()[0].get("flagd-selector"), None);
    let mut changed = flags();
    changed["on"]["defaultVariant"] = "off".into();
    edge.change(changed.clone());
    until(|| events.lock().unwrap().iter().any(|e| e.kind == EventKind::ConfigurationChanged))
        .await;
    let value = provider.resolve_bool_value("on", &EvaluationContext::default()).await.unwrap();
    assert!(!value.value);

    edge.stop().await;
    until(|| provider.state() == ProviderState::Stale).await;
    edge.restart().await;
    until(|| provider.state() == ProviderState::Ready).await;

    edge.serve(|serving| serving.refuse = true);
    until(|| provider.state() == ProviderState::Error).await;
    edge.serve(|serving| serving.refuse = false);
    until(|| provider.state() == ProviderState::Ready).await;
    provider.shutdown().await;
}

#[tokio::test]
async fn a_start_against_a_refusing_or_silent_edge_fails() {
    let refusing = Edge::refusing().await;
    let error = refusing.provider().start().await.unwrap_err();
    assert_eq!(error.message, "the edge refuses this key: the key is not valid");
    let silent = Edge::start(None).await;
    let mut options = silent.options();
    options.connect_timeout = Duration::from_millis(100);
    let provider = BiatecFeatureProvider::new(options).unwrap();
    assert!(provider.start().await.unwrap_err().message.contains("cannot be reached"));
    silent.change(flags());
    until(|| provider.state() == ProviderState::Ready).await;
    provider.shutdown().await;
}

#[tokio::test]
async fn speaks_tls_only_when_asked() {
    // The edge of the test has no TLS: a client that asks for it does not get through.
    let edge = Edge::start(Some(flags())).await;
    let mut options = edge.options();
    options.tls = Some(Tls::System);
    options.connect_timeout = Duration::from_millis(500);
    let provider = BiatecFeatureProvider::new(options).unwrap();
    assert!(provider.start().await.is_err());
    assert!(edge.seen().is_empty());
    provider.shutdown().await;
}
