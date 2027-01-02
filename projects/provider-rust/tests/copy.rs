//! The saved copy in a directory, with the golden vectors of docs/PROVIDERS.md, section 6.

mod common;

use std::sync::Arc;
use std::sync::atomic::AtomicI64;
use std::time::Duration;

use biatec_feature_provider::{
    BiatecFeatureProvider, CopyOptions, CopyStore, DirectoryCopy, ProviderState, Snapshot,
    copy_source,
};
use common::*;
use serde_json::{Value, json};

const SAVED_AT: i64 = 1_798_900_000_000;
const ID: &str = "37e3e56647df574cfffc0c37a0ea7f7c9cfdcf3b81ae0d65328c929591337ec7";
const DOMAIN_ID: &str = "f4598100075c62b2e75f1c00d17dc46ffa32c901b3cc505eb2ae6d740a76b5fd";

fn clock() -> Arc<FakeClock> {
    Arc::new(FakeClock(AtomicI64::new(SAVED_AT)))
}

/// A directory of its own, removed when dropped.
struct Directory(std::path::PathBuf);

impl Directory {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("biatec-copy-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        Self(path)
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn snapshot(flags: &str, context: Value) -> Snapshot {
    Snapshot { flags: flags.into(), context: context.as_object().cloned() }
}

#[tokio::test]
async fn writes_the_golden_files() {
    let directory = Directory::new("golden");
    let cases = [
        (
            copy_source("edge.example.com:8013", Some("shop"), "server-key\n", None),
            ID,
            snapshot(r#"{"flags":{}}"#, json!({ "region": "eu" })),
        ),
        (
            copy_source(
                "edge.example.com:8013",
                Some("shop"),
                "\t server-<&>-key\u{a0}\n",
                Some("ž obchod <&>"),
            ),
            DOMAIN_ID,
            snapshot(
                r#"{"flags":{},"metadata":{"owner":"Žofia <&> /"}}"#,
                json!({ "city": "Košice" }),
            ),
        ),
    ];
    for (source, id, snapshot) in cases {
        let copy = DirectoryCopy::new(&directory.0, &source, clock());
        assert_eq!(copy.read().await, None);
        copy.write(&snapshot).await.unwrap();
        let file = directory.0.join(format!("{}.json", &id[..24]));
        let content: Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(
            content,
            json!({ "version": 1, "id": id, "flags": snapshot.flags, "context": snapshot.context, "savedAt": SAVED_AT })
        );
        let saved = copy.read().await.unwrap();
        assert_eq!((saved.snapshot, saved.saved_at), (snapshot, SAVED_AT));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &std::path::Path| {
                std::fs::metadata(path).unwrap().permissions().mode() & 0o777
            };
            assert_eq!(mode(&file), 0o600);
            assert_eq!(mode(&directory.0), 0o700);
        }
        copy.clear().await;
        assert!(!file.exists());
        copy.clear().await;
    }
}

#[tokio::test]
async fn reads_nothing_that_is_not_as_described() {
    let directory = Directory::new("bad");
    let source = copy_source("edge:8013", None, "key", None);
    let copy = DirectoryCopy::new(&directory.0, &source, clock());
    copy.write(&snapshot(r#"{"flags":{}}"#, Value::Null)).await.unwrap();
    let file = std::fs::read_dir(&directory.0).unwrap().next().unwrap().unwrap().path();
    let good: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert!(good.get("context").is_none());
    for (name, value) in [
        ("version", json!(2)),
        ("id", json!("other")),
        ("flags", json!(1)),
        ("savedAt", json!("1")),
        ("savedAt", json!(1e300)),
        ("savedAt", json!(u64::MAX)),
        ("savedAt", json!(-1e300)),
    ] {
        let mut bad = good.clone();
        bad[name] = value;
        std::fs::write(&file, bad.to_string()).unwrap();
        assert_eq!(copy.read().await, None, "{name}");
    }
    std::fs::write(&file, "no").unwrap();
    assert_eq!(copy.read().await, None);
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    assert_eq!(copy.read().await, None, "not a file");
    // Nowhere to write: an error, and no temporary file is left.
    assert!(copy.write(&snapshot("{}", Value::Null)).await.is_err());
    assert_eq!(std::fs::read_dir(&directory.0).unwrap().count(), 1);
}

#[tokio::test]
async fn a_deletion_that_failed_is_done_before_the_copy_is_read() {
    let directory = Directory::new("deletion");
    let source = copy_source("edge:8013", None, "key", None);
    let copy = DirectoryCopy::new(&directory.0, &source, clock());
    let id_file = {
        copy.write(&snapshot("{}", Value::Null)).await.unwrap();
        std::fs::read_dir(&directory.0).unwrap().next().unwrap().unwrap().path()
    };
    // A directory in the place of the file cannot be removed as a file.
    std::fs::remove_file(&id_file).unwrap();
    std::fs::create_dir(&id_file).unwrap();
    copy.clear().await;
    // Another instance shares the note, and does not use the copy.
    let other = DirectoryCopy::new(&directory.0, &source, clock());
    assert_eq!(other.read().await, None);
    std::fs::remove_dir(&id_file).unwrap();
    std::fs::write(&id_file, json!({ "version": 1 }).to_string()).unwrap();
    assert_eq!(other.read().await, None);
    assert!(!id_file.exists(), "deleted before it was read");
    // A write replaces the copy, and the note is gone.
    other.write(&snapshot("{}", Value::Null)).await.unwrap();
    assert!(other.read().await.is_some());
}

#[tokio::test]
async fn an_application_starts_from_its_directory() {
    let directory = Directory::new("start");
    let mut edge = Edge::start(Some(flags())).await;
    let mut options = edge.options();
    options.copy = Some(CopyOptions::directory(&directory.0));
    options.connect_timeout = Duration::from_secs(20);
    let first = BiatecFeatureProvider::new(options.clone()).unwrap();
    first.start().await.unwrap();
    first.shutdown().await;
    edge.stop().await;

    let second = BiatecFeatureProvider::new(options).unwrap();
    second.start().await.unwrap();
    assert_eq!(second.state(), ProviderState::Stale);
    edge.restart().await;
    until(|| second.state() == ProviderState::Ready).await;
    second.shutdown().await;
}
