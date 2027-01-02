//! The saved copy in Redis: the golden vectors of docs/PROVIDERS.md with a fake client, and the
//! connection against a real server at `REDIS_URL`.

mod common;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use biatec_feature_provider::{
    BiatecFeatureProvider, CopyOptions, CopyStore, ProviderState, RedisCommands, RedisCopy,
    RedisOptions, Snapshot, copy_source,
};
use common::*;
use serde_json::{Value, json};

const SAVED_AT: i64 = 1_798_900_000_000;

#[derive(Default)]
struct Memory {
    values: Mutex<HashMap<String, (String, Option<Duration>)>>,
    away: AtomicBool,
    hanging: AtomicBool,
}

impl Memory {
    async fn check(&self) -> Result<(), String> {
        if self.hanging.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        match self.away.load(Ordering::SeqCst) {
            true => Err("connection refused".into()),
            false => Ok(()),
        }
    }
}

#[async_trait]
impl RedisCommands for Memory {
    async fn get(&self, key: &str) -> Result<Option<String>, String> {
        self.check().await?;
        Ok(self.values.lock().unwrap().get(key).map(|(value, _)| value.clone()))
    }

    async fn set(&self, key: &str, value: &str, expire: Option<Duration>) -> Result<(), String> {
        self.check().await?;
        self.values.lock().unwrap().insert(key.into(), (value.into(), expire));
        Ok(())
    }

    async fn del(&self, key: &str) -> Result<(), String> {
        self.check().await?;
        self.values.lock().unwrap().remove(key);
        Ok(())
    }
}

fn copy(options: &RedisOptions, source: &str, key: &str, max_age: Option<Duration>) -> RedisCopy {
    RedisCopy::new(options, source, key, max_age, Arc::new(FakeClock(AtomicI64::new(SAVED_AT))))
}

fn snapshot(flags: &str, context: Value) -> Snapshot {
    Snapshot { flags: flags.into(), context: context.as_object().cloned() }
}

/// The two examples of the document: source, key, id, body and mac as written there.
fn golden() -> [(String, &'static str, Snapshot, &'static str, &'static str, &'static str); 2] {
    [
        (
            copy_source("edge.example.com:8013", Some("shop"), "server-key\n", None),
            "server-key\n",
            snapshot(r#"{"flags":{}}"#, json!({ "region": "eu" })),
            "37e3e56647df574cfffc0c37a0ea7f7c9cfdcf3b81ae0d65328c929591337ec7",
            r#"{"id":"37e3e56647df574cfffc0c37a0ea7f7c9cfdcf3b81ae0d65328c929591337ec7","flags":"{\"flags\":{}}","context":{"region":"eu"},"savedAt":1798900000000}"#,
            "pixbWFzFzThokjynGDq82lhuNis/Ju7V4PgPzjRdxyQ=",
        ),
        (
            copy_source(
                "edge.example.com:8013",
                Some("shop"),
                "\t server-<&>-key\u{a0}\n",
                Some("ž obchod <&>"),
            ),
            "\t server-<&>-key\u{a0}\n",
            snapshot(
                r#"{"flags":{},"metadata":{"owner":"Žofia <&> /"}}"#,
                json!({ "city": "Košice" }),
            ),
            "f4598100075c62b2e75f1c00d17dc46ffa32c901b3cc505eb2ae6d740a76b5fd",
            r#"{"id":"f4598100075c62b2e75f1c00d17dc46ffa32c901b3cc505eb2ae6d740a76b5fd","flags":"{\"flags\":{},\"metadata\":{\"owner\":\"Žofia <&> /\"}}","context":{"city":"Košice"},"savedAt":1798900000000}"#,
            "aIyvz9kWEYf5RNOjbKWMpvy0Vtt3tPM5WbCnuYk3eII=",
        ),
    ]
}

#[tokio::test]
async fn writes_and_reads_the_golden_values() {
    let memory = Arc::new(Memory::default());
    let options = RedisOptions::client(memory.clone());
    for (source, key, snapshot, id, body, mac) in golden() {
        let copy = copy(&options, &source, key, Some(Duration::from_secs(60)));
        copy.write(&snapshot).await.unwrap();
        let name = format!("biatec:feature:copy:{id}");
        let (value, expire) = memory.values.lock().unwrap()[&name].clone();
        assert_eq!(expire, Some(Duration::from_secs(60)));
        assert_eq!(
            serde_json::from_str::<Value>(&value).unwrap(),
            json!({ "version": 1, "body": body, "mac": mac })
        );
        // As another provider wrote it.
        let stored = json!({ "version": 1, "body": body, "mac": mac }).to_string();
        memory.values.lock().unwrap().insert(name.clone(), (stored, None));
        let saved = copy.read().await.unwrap();
        assert_eq!((saved.snapshot, saved.saved_at), (snapshot, SAVED_AT));
        copy.close().await;
        copy.clear().await;
        assert_eq!(copy.read().await, None);
    }
}

#[tokio::test]
async fn refuses_what_was_not_signed_with_the_key() {
    let memory = Arc::new(Memory::default());
    let options = RedisOptions::client(memory.clone());
    let source = copy_source("edge:8013", None, "key", None);
    let copy_of = copy(&options, &source, "key", None);
    copy_of.write(&snapshot("{}", Value::Null)).await.unwrap();
    let name = memory.values.lock().unwrap().keys().next().unwrap().clone();
    let good: Value = serde_json::from_str(&memory.values.lock().unwrap()[&name].0).unwrap();
    assert!(copy_of.read().await.is_some());
    assert_eq!(copy(&options, &source, "another", None).read().await, None);
    for (field, value) in [
        ("version", json!(2)),
        ("mac", json!("AAAA")),
        ("mac", json!("not base64!")),
        ("body", json!(good["body"].as_str().unwrap().replace("{}", "[]"))),
        ("body", json!(1)),
    ] {
        let mut bad = good.clone();
        bad[field] = value;
        memory.values.lock().unwrap().insert(name.clone(), (bad.to_string(), None));
        assert_eq!(copy_of.read().await, None, "{field}");
    }
}

#[tokio::test]
async fn no_failure_of_redis_reaches_the_application() {
    let memory = Arc::new(Memory::default());
    let mut options = RedisOptions::client(memory.clone());
    options.timeout = Duration::from_millis(20);
    let source = copy_source("edge:8013", Some("away"), "key", None);
    let copy_of = copy(&options, &source, "key", None);
    copy_of.write(&snapshot("{}", Value::Null)).await.unwrap();
    memory.away.store(true, Ordering::SeqCst);
    assert_eq!(copy_of.read().await, None);
    assert!(copy_of.write(&snapshot("{}", Value::Null)).await.is_err());
    copy_of.clear().await;
    memory.away.store(false, Ordering::SeqCst);
    memory.hanging.store(true, Ordering::SeqCst);
    assert_eq!(copy_of.read().await, None, "the deletion that is still to be done hangs");
    memory.hanging.store(false, Ordering::SeqCst);
    // The deletion is done before the copy is read, by another instance too.
    assert_eq!(copy(&options, &source, "key", None).read().await, None);
    assert!(memory.values.lock().unwrap().is_empty());
}

fn server() -> Option<String> {
    let url = std::env::var("REDIS_URL").ok();
    if url.is_none() {
        eprintln!("skipped: REDIS_URL is not set");
    }
    url
}

#[tokio::test]
async fn keeps_the_copy_in_a_real_redis() {
    let Some(url) = server() else { return };
    let mut options = RedisOptions::url(&url);
    options.prefix = format!("biatec:test:{}:", std::process::id());
    let source = copy_source("edge:8013", Some("real"), "key", None);
    let copy_of = copy(&options, &source, "key", Some(Duration::from_secs(60)));
    assert_eq!(copy_of.read().await, None);
    let flags = snapshot(r#"{"flags":{}}"#, json!({ "region": "eu" }));
    copy_of.write(&flags).await.unwrap();
    assert_eq!(copy_of.read().await.unwrap().snapshot, flags);
    // The key expires.
    let mut connection = redis::Client::open(url.as_str())
        .unwrap()
        .get_multiplexed_async_connection()
        .await
        .unwrap();
    let name = format!("{}{}", options.prefix, "*");
    let keys: Vec<String> =
        redis::cmd("KEYS").arg(name).query_async(&mut connection).await.unwrap();
    let left: i64 = redis::cmd("PTTL").arg(&keys[0]).query_async(&mut connection).await.unwrap();
    assert!(left > 0 && left <= 60_000);
    copy_of.close().await;
    assert!(copy_of.read().await.is_some(), "the connection is opened again");
    copy_of.clear().await;
    assert_eq!(copy_of.read().await, None);
    let forever = copy(&options, &source, "key", None);
    forever.write(&flags).await.unwrap();
    forever.clear().await;
}

#[tokio::test]
async fn a_redis_that_is_away_neither_stops_nor_fails_the_provider() {
    let mut options = RedisOptions::url("redis://127.0.0.1:1");
    options.timeout = Duration::from_millis(100);
    let source = copy_source("edge:8013", None, "key", None);
    let copy_of = copy(&options, &source, "key", None);
    assert_eq!(copy_of.read().await, None);
    assert!(copy_of.write(&snapshot("{}", Value::Null)).await.is_err());
    assert_eq!(copy(&RedisOptions::url("no address"), &source, "key", None).read().await, None);

    let edge = Edge::start(Some(flags())).await;
    let mut provider_options = edge.options();
    provider_options.copy = Some(CopyOptions::redis(options));
    let provider = BiatecFeatureProvider::new(provider_options).unwrap();
    provider.start().await.unwrap();
    assert_eq!(provider.state(), ProviderState::Ready);
    provider.shutdown().await;
}

#[tokio::test]
async fn an_application_starts_from_redis() {
    let Some(url) = server() else { return };
    let mut edge = Edge::start(Some(flags())).await;
    let mut options = edge.options();
    let mut redis = RedisOptions::url(url);
    redis.prefix = format!("biatec:test:{}:start:", std::process::id());
    options.copy = Some(CopyOptions::redis(redis));
    options.connect_timeout = Duration::from_secs(20);
    let first = BiatecFeatureProvider::new(options.clone()).unwrap();
    first.start().await.unwrap();
    first.shutdown().await;
    edge.stop().await;
    let second = BiatecFeatureProvider::new(options).unwrap();
    second.start().await.unwrap();
    assert_eq!(second.state(), ProviderState::Stale);
    second.shutdown().await;
}
