//! What the rest of the control plane relies on, and every database engine has to do.
//! The tests know only the interfaces, so that a new engine only has to run them.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use biatec_control_plane::auth::OPERATOR;
use biatec_control_plane::change::AuditEntry;
use biatec_control_plane::db::{
    Attempt, AuditFilter, Claim, Database, EdgeStatus, Error, GitSourceApplied, GitSourceSettings,
    GroupKey, GroupToProvision, KnownIdentity, NewCustomRole, NewDelivery, NewEdgeKey,
    NewEnvironment, NewExposure, NewIdentity, NewMetric, NewProject, NewRequest, NewRequests,
    NewRole, NewSchedule, NewSdkKey, NewSession, NewSnapshot, NewToken, NewUsage, NewUser,
    NewWebhook, Outdated, Published, Task, Terms, Timestamp, Transaction, UserKey, UserToProvision,
    WarehouseSettings, WebhookSettings,
};
use biatec_control_plane::events;
use biatec_control_plane::model::{FlagConfig, FlagUpdate, Metric, MetricKind, NewExperiment};
use biatec_proto::clock::{Clock, SystemClock};
use biatec_proto::sync::{ReportEventsRequest, RequestCount};
use futures::StreamExt;
use serde_json::json;
use tokio::time::timeout;
use uuid::Uuid;

mod database;

/// Long enough for a statement that does not have to wait.
const SOON: Duration = Duration::from_secs(5);
/// Long enough to see that one waits.
const WHILE: Duration = Duration::from_millis(300);

/// A database with two environments and the projects `a` and `b`.
async fn prepared() -> (Arc<dyn Database>, database::Own) {
    let (db, _, own) = database::create().await;
    let mut tx = db.begin().await.unwrap();
    for (position, key) in ["production", "development"].into_iter().enumerate() {
        let position = position as i32;
        let environment = NewEnvironment { key, name: key, protected: position == 0, position };
        tx.insert_environment(&environment).await.unwrap();
    }
    for key in ["a", "b"] {
        tx.insert_project(&project(key)).await.unwrap();
    }
    tx.commit().await.unwrap();
    (db, own)
}

fn project(key: &str) -> NewProject<'_> {
    NewProject { key, name: key, description: "", organization: OPERATOR }
}

/// Whether the project exists, for others.
async fn exists(db: &dyn Database, key: &str) -> bool {
    db.project_keys().await.unwrap().iter().any(|project| project == key)
}

#[tokio::test]
async fn migrations_can_run_again() {
    let (db, _own) = prepared().await;
    db.migrate().await.unwrap();
    db.ping().await.unwrap();
    assert!(db.connections().open > 0 && exists(&*db, "a").await);
}

#[tokio::test]
async fn only_a_commit_changes_something() {
    let (db, _own) = prepared().await;
    let mut tx = db.begin().await.unwrap();
    tx.insert_project(&project("dropped")).await.unwrap();
    assert_eq!(tx.project("dropped").await.unwrap().name, "dropped");
    drop(tx);
    let mut tx = db.begin().await.unwrap();
    tx.insert_project(&project("rolled-back")).await.unwrap();
    tx.rollback().await.unwrap();

    let mut tx = db.begin().await.unwrap();
    tx.insert_project(&project("before")).await.unwrap();
    for attempt in ["first", "second"] {
        tx.savepoint().await.unwrap();
        tx.insert_project(&project(attempt)).await.unwrap();
        // Also after an error.
        tx.insert_project(&project("a")).await.unwrap_err();
        tx.undo().await.unwrap();
    }
    tx.insert_project(&project("after")).await.unwrap();
    assert!(!exists(&*db, "after").await);
    tx.commit().await.unwrap();
    assert_eq!(db.project_keys().await.unwrap(), ["a", "after", "b", "before"]);
}

#[tokio::test]
async fn errors_tell_what_is_wrong() {
    let (db, _own) = prepared().await;
    let begin = async || db.begin().await.unwrap();
    let twice = begin().await.insert_project(&project("a")).await;
    assert!(matches!(twice, Err(Error::Unique(_))), "{twice:?}");
    let nowhere = NewProject { organization: "nobody", ..project("c") };
    let nowhere = begin().await.insert_project(&nowhere).await;
    assert!(matches!(nowhere, Err(Error::ForeignKey(_))), "{nowhere:?}");
    let missing = begin().await.project("c").await;
    assert!(matches!(missing, Err(Error::NotFound)), "{missing:?}");
    let mut report = db.report().await.unwrap();
    let (project, name, unit) = ("a".into(), "buy".into(), "u".into());
    let unusable = NewMetric { project, name, unit, value: 1.0, at: i64::MAX, fields: None };
    // One strange number must not cost the whole report.
    let smallest = NewMetric { value: f64::from_bits(1), at: 0, ..unusable.clone() };
    report.add_metrics("production", &[smallest]).await.unwrap();
    let unusable = report.add_metrics("production", &[unusable]).await;
    assert!(matches!(unusable, Err(Error::Data(_))), "{unusable:?}");
}

#[tokio::test]
async fn keys_differ_by_every_character() {
    let (db, _own) = prepared().await;
    let mut tx = db.begin().await.unwrap();
    for key in ["A", "á"] {
        tx.insert_project(&project(key)).await.unwrap();
    }
    for key in ["a", "A", "á"] {
        assert_eq!(tx.project(key).await.unwrap().key, key);
    }
    // No key ends with a space, but a request can ask for one.
    assert!(tx.project("a ").await.is_err());
    let mut report = db.report().await.unwrap();
    assert!(report.keep_projects(&["a "]).await.unwrap().is_empty());
}

/// Whether the second one has to wait for the first one to end.
async fn waits(
    db: &Arc<dyn Database>,
    first: impl AsyncFnOnce(&mut dyn Transaction),
    second: impl AsyncFnOnce(&mut dyn Transaction),
) -> bool {
    let mut holder = db.begin().await.unwrap();
    first(&mut *holder).await;
    let mut other = db.begin().await.unwrap();
    let mut work = std::pin::pin!(second(&mut *other));
    if timeout(WHILE, &mut work).await.is_ok() {
        return false;
    }
    holder.commit().await.unwrap();
    timeout(SOON, work).await.expect("goes on after the first one has ended");
    true
}

#[tokio::test]
async fn locks_keep_out_only_those_that_disturb() {
    let (db, _own) = prepared().await;
    let lock = async |tx: &mut dyn Transaction| assert!(tx.lock_project("a").await.unwrap());
    let other = async |tx: &mut dyn Transaction| assert!(tx.lock_project("b").await.unwrap());
    let keep = async |tx: &mut dyn Transaction| tx.keep_project("a").await.unwrap();
    let claim = async |tx: &mut dyn Transaction| assert!(tx.claim_project("a").await.unwrap());
    let organization =
        async |tx: &mut dyn Transaction| tx.lock_organization(OPERATOR).await.unwrap();
    let insert = async |tx: &mut dyn Transaction| tx.insert_project(&project("c")).await.unwrap();
    let setup = async |tx: &mut dyn Transaction| tx.lock_task(Task::Setup).await.unwrap();
    let create =
        async |tx: &mut dyn Transaction| tx.lock_task(Task::CreateOrganization).await.unwrap();
    assert!(waits(&db, lock, lock).await, "one writer at a time");
    assert!(waits(&db, organization, organization).await);
    assert!(waits(&db, setup, setup).await);
    assert!(waits(&db, keep, claim).await, "a project that is in use cannot be deleted");
    assert!(!waits(&db, setup, create).await);
    assert!(!waits(&db, lock, other).await);
    assert!(!waits(&db, keep, keep).await);
    assert!(!waits(&db, keep, lock).await);
    assert!(!waits(&db, insert, organization).await, "whoever adds something does not disturb");
    let mut tx = db.begin().await.unwrap();
    assert!(!tx.lock_project("gone").await.unwrap() && !tx.claim_project("gone").await.unwrap());
    assert_eq!(tx.lock_projects_of(OPERATOR).await.unwrap(), ["a", "b"]);
    tx.claim_projects_of(OPERATOR).await.unwrap();
}

/// A request that is given up leaves nothing behind that others would wait for.
#[tokio::test]
async fn a_dropped_transaction_frees_its_locks() {
    let (db, _own) = prepared().await;
    for in_a_statement in [false, true] {
        let mut dropped = db.begin().await.unwrap();
        assert!(dropped.claim_project("a").await.unwrap());
        if in_a_statement {
            let mut holder = db.begin().await.unwrap();
            assert!(holder.claim_project("b").await.unwrap());
            assert!(timeout(WHILE, dropped.claim_project("b")).await.is_err());
            drop(dropped);
            holder.rollback().await.unwrap();
        } else {
            drop(dropped);
        }
        let mut tx = db.begin().await.unwrap();
        assert!(timeout(SOON, tx.claim_project("a")).await.expect("free").unwrap());
        tx.rollback().await.unwrap();
    }
}

/// The longest keys that the API allows, with characters of several bytes where it allows
/// them.
#[tokio::test]
async fn the_longest_keys_fit() {
    let (db, _own) = prepared().await;
    let [environment, organization, segment] = ["e", "o", "s"].map(|key| key.repeat(100));
    let name = format!("{organization}.{}", "p".repeat(100));
    let flag = "f".repeat(200);
    let mut tx = db.begin().await.unwrap();
    let person = NewUser {
        id: Uuid::new_v4(),
        username: &"ž".repeat(350),
        display_name: "",
        password_hash: "x",
    };
    tx.insert_user(&person).await.unwrap();
    let new =
        NewEnvironment { key: &environment, name: &environment, protected: false, position: 3 };
    tx.insert_environment(&new).await.unwrap();
    tx.insert_organization(&organization, "", false, person.id).await.unwrap();
    let new = NewProject { key: &name, name: "", description: "", organization: &organization };
    tx.insert_project(&new).await.unwrap();
    for (user_id, group) in [(Some(person.id), None), (None, Some("ž".repeat(350)))] {
        let role = NewRole {
            organization: &organization,
            user_id,
            group_name: group.as_deref(),
            role: "approver",
            project: Some(&name),
            environment: Some(&environment),
        };
        tx.insert_role(&role).await.unwrap();
    }
    let new = json!({ "key": flag, "type": "boolean", "variants": { "on": true, "off": false } });
    tx.insert_flag(&name, &serde_json::from_value(new).unwrap()).await.unwrap();
    let config = json!({ "enabled": true, "fallthrough": { "variant": "on" } });
    let config: FlagConfig = serde_json::from_value(config).unwrap();
    for version in 1..=2 {
        tx.save_config(&name, &flag, &environment, &config, "eva").await.unwrap();
        let stored = tx.config(&name, &flag, &environment).await.unwrap().unwrap();
        assert_eq!(stored.version, version);
    }
    let new = json!({ "key": segment, "name": "", "rule": { "conditions": [] } });
    tx.save_segment(&name, &serde_json::from_value(new).unwrap()).await.unwrap();
    let new = json!({
        "key": "x".repeat(100), "name": "", "environment": environment, "flag": flag,
        "control_variant": "on", "metrics": [],
    });
    let new: NewExperiment = serde_json::from_value(new).unwrap();
    let experiment = tx.insert_experiment(Uuid::new_v4(), &name, &new).await.unwrap().id;
    tx.commit().await.unwrap();

    let [unit, event, variant] = [700, 100, 100].map(|bytes| "ž".repeat(bytes / 2));
    for stored in 1..=2 {
        let mut report = db.report().await.unwrap();
        assert_eq!(report.keep_projects(&[&name]).await.unwrap().len(), 1);
        report.stored_today(&[&name]).await.unwrap();
        let (unit, variant) = (unit.clone(), variant.clone());
        let metric = NewMetric {
            project: name.clone(),
            name: event.clone(),
            unit: unit.clone(),
            value: 1.0,
            at: 0,
            fields: None,
        };
        report.add_metrics(&environment, &[metric]).await.unwrap();
        let usage = NewUsage {
            project: name.clone(),
            flag: flag.clone(),
            variant: variant.clone(),
            count: 1,
        };
        report.add_usage(&environment, &[usage]).await.unwrap();
        let exposure = NewExposure { experiment, unit, variant, multiple: false, first_at: 0 };
        report.add_exposures(&[exposure]).await.unwrap();
        report.commit().await.unwrap();
        assert_eq!(db.usage(&name, &flag).await.unwrap()[0].count, stored);
    }
    let mut tx = db.begin().await.unwrap();
    tx.claim_projects_of(&organization).await.unwrap();
    tx.delete_organization(&organization).await.unwrap();
    tx.commit().await.unwrap();
}

/// As the text that was sent, whatever a database would make of the JSON in it.
#[tokio::test]
async fn custom_fields_of_events_are_kept_as_they_are() {
    let (db, _own) = prepared().await;
    let fields = r#"{"big":9007199254740993,"small":0.1,"text":"žluťoučký \\ \" 😀","b":true,"n":null,"s":{"list":[1,{"a":"b"}]}}"#;
    let long = format!(r#"{{"a":"{}"}}"#, "x".repeat(2_040));
    let metric = |unit: &str, fields: Option<&str>| NewMetric {
        project: "a".into(),
        name: "buy".into(),
        unit: unit.into(),
        value: 1.0,
        // 2027-01-15.
        at: 1_800_000_000_000,
        fields: fields.map(str::to_owned),
    };
    let mut report = db.report().await.unwrap();
    // Two that differ only in their fields are in an order that pages can rely on.
    let metrics = [
        metric("1", Some(fields)),
        metric("2", None),
        metric("3", Some(&long)),
        metric("4", Some(r#"{"a":2}"#)),
        metric("4", Some(r#"{"a":1}"#)),
    ];
    report.add_metrics("production", &metrics).await.unwrap();
    report.commit().await.unwrap();
    let mut stored = vec![];
    for offset in 0..metrics.len() as i64 {
        let page = db.exported_events(OPERATOR, "2027-01-15", offset, 1).await.unwrap();
        stored.extend(page.into_iter().map(|event| event.fields));
    }
    let expected = [Some(fields), None, Some(&long), Some(r#"{"a":1}"#), Some(r#"{"a":2}"#)];
    assert_eq!(stored.iter().map(Option::as_deref).collect::<Vec<_>>(), expected);
}

#[tokio::test]
async fn announcements_come_with_the_commit() {
    let (db, _own) = prepared().await;
    let mut changes = db.changes().await.unwrap();
    let started = std::time::Instant::now();
    assert!(changes.wait(WHILE).await.unwrap() && started.elapsed() >= WHILE, "nothing yet");
    let mut tx = db.begin().await.unwrap();
    tx.announce().await.unwrap();
    let mut heard = tokio::spawn(async move { changes.wait(SOON * 10).await.unwrap() });
    assert!(timeout(WHILE, &mut heard).await.is_err(), "the change can still be undone");
    tx.commit().await.unwrap();
    assert!(timeout(SOON, heard).await.unwrap().unwrap());
}

/// The id of a running experiment in the project.
async fn experiment(db: &dyn Database, project: &str) -> Uuid {
    let metric = |event: &str, kind| Metric {
        event: event.into(),
        kind,
        guardrail: false,
        lower_is_better: false,
    };
    let new = NewExperiment {
        key: "e".into(),
        name: "e".into(),
        hypothesis: String::new(),
        environment: "production".into(),
        flag: "f".into(),
        control_variant: "off".into(),
        metrics: vec![metric("buy", MetricKind::Conversion), metric("pay", MetricKind::Mean)],
    };
    let flag = serde_json::json!({ "key": "f", "type": "boolean",
                                   "variants": { "on": true, "off": false } });
    let id = Uuid::new_v4();
    let mut tx = db.begin().await.unwrap();
    tx.insert_flag(project, &serde_json::from_value(flag).unwrap()).await.unwrap();
    let record = tx.insert_experiment(id, project, &new).await.unwrap();
    assert_eq!((record.id, record.status.as_str()), (id, "draft"));
    assert_eq!(tx.running_with(project, "f", None).await.unwrap(), None);
    tx.start_experiment(id, &[("on".into(), 1), ("off".into(), 1)].into()).await.unwrap();
    assert_eq!(tx.running_with(project, "f", None).await.unwrap().as_deref(), Some("e"));
    assert_eq!(tx.running_with(project, "f", Some("development")).await.unwrap(), None);
    tx.commit().await.unwrap();
    id
}

#[tokio::test]
async fn reports_are_added_to_what_is_stored() {
    let (db, _own) = prepared().await;
    let id = experiment(&*db, "a").await;
    let exposure = |unit: &str, variant: &str, first_at| {
        let (unit, variant) = (unit.into(), variant.into());
        NewExposure { experiment: id, unit, variant, multiple: false, first_at }
    };
    let metric = |name: &str, unit: &str, value, at| NewMetric {
        project: "a".into(),
        name: name.into(),
        unit: unit.into(),
        value,
        at,
        fields: None,
    };
    let usage = |count| {
        let (project, flag, variant) = ("a".into(), "f".into(), "on".into());
        vec![NewUsage { project, flag, variant, count }]
    };

    let mut report = db.report().await.unwrap();
    let batch = Uuid::new_v4();
    assert!(report.is_new(batch).await.unwrap() && !report.is_new(batch).await.unwrap());
    let projects = report.projects_of_experiments(&[id, Uuid::new_v4()]).await.unwrap();
    assert_eq!(projects, ["a"]);
    let owners = report.keep_projects(&["a", "gone"]).await.unwrap();
    assert_eq!(owners, [("a".into(), OPERATOR.into())].into());
    let running = report.running_experiments(&["a", "b"], "production").await.unwrap();
    assert_eq!((running.len(), running[0].id, running[0].events.len()), (1, id, 2));
    assert!(
        running[0].variants.contains(&"on".into()) && running[0].events.contains(&"pay".into())
    );
    assert!(report.running_experiments(&["a"], "development").await.unwrap().is_empty());
    assert_eq!(report.stored_today(&["a", "b"]).await.unwrap()["b"], 0);
    report.count_stored(&[("a".into(), 4)].into()).await.unwrap();
    assert_eq!(report.stored_today(&["a"]).await.unwrap()["a"], 4);
    let first = [exposure("changes", "on", 5_000), exposure("stays", "on", 5_000)];
    report.add_exposures(&first).await.unwrap();
    report.add_usage("production", &usage(2)).await.unwrap();
    report.commit().await.unwrap();

    let mut report = db.report().await.unwrap();
    assert!(!report.is_new(batch).await.unwrap());
    let known = report.exposed(&[(id, "stays"), (id, "new"), (id, "Stays")]).await.unwrap();
    assert_eq!(known, [(id, "stays".into())].into());
    let second = [
        exposure("changes", "off", 9_000),
        exposure("new", "off", 1),
        exposure("stays", "on", 3_000),
    ];
    report.add_exposures(&second).await.unwrap();
    let metrics = [
        metric("buy", "stays", 1.0, 2_999),
        metric("buy", "stays", 1.0, 3_000),
        metric("buy", "stays", 1.0, 3_001),
        metric("pay", "stays", 1.0907025731743183, 4_000),
        metric("pay", "stays", 0.9092974268256817, 4_000),
        metric("pay", "stays", 3.0, 4_000),
        metric("pay", "stays", 1e200, 4_000),
    ];
    report.add_metrics("production", &metrics).await.unwrap();
    report.add_usage("production", &usage(3)).await.unwrap();
    report.commit().await.unwrap();

    assert_eq!(db.usage("a", "f").await.unwrap()[0].count, 5);
    let mut tx = db.begin().await.unwrap();
    let plan = tx.plan("a", "e").await.unwrap().unwrap();
    assert_eq!(tx.units(id).await.unwrap(), [("on".into(), 1), ("off".into(), 1)].into());
    assert_eq!(tx.count_excluded(id).await.unwrap(), 1);
    // The purchase 1 ms before the first exposure is what the unit did before. That is
    // the covariate of CUPED, and the payments afterwards are not.
    for (event, kind, value, before) in
        [("buy", MetricKind::Conversion, 1.0, 1.0), ("pay", MetricKind::Mean, 5.0, 0.0)]
    {
        let totals = tx.totals("a", &plan, event, kind, 1e100, 14).await.unwrap();
        let on = totals.iter().find(|t| t.variant == "on").unwrap();
        assert_eq!((on.units, on.sum, on.sum_of_squares), (1, value, value * value), "{event}");
        let history = (on.sum_before, on.sum_of_squares_before, on.sum_of_products, on.covered);
        assert_eq!(history, (before, before, value * before, before as i64), "{event}");
        let off = totals.iter().find(|t| t.variant == "off").unwrap();
        assert_eq!((off.units, off.sum, off.sum_before, off.covered), (1, 0.0, 0.0, 0));
    }
    // Before the window of the covariate nothing is left.
    let narrow = tx.totals("a", &plan, "buy", MetricKind::Conversion, 1e100, 0).await.unwrap();
    assert!(narrow.iter().all(|t| t.covered == 0));
    // The page of units for a warehouse is in order, and a cursor continues it.
    let page = tx.exposures(id, "", 2).await.unwrap();
    assert_eq!(page.iter().map(|r| r.unit.as_str()).collect::<Vec<_>>(), ["changes", "new"]);
    assert!(page[0].multiple && page[0].first_at == 5_000 && page[1].variant == "off");
    let rest = tx.exposures(id, "new", 5).await.unwrap();
    assert_eq!(rest.iter().map(|r| r.unit.as_str()).collect::<Vec<_>>(), ["stays"]);
    assert_eq!(rest[0].first_at, 3_000);
}

#[tokio::test]
async fn events_of_a_deleted_project_are_erased() {
    let (db, _own) = prepared().await;
    let id = experiment(&*db, "a").await;
    let add = async |project: &str| {
        let (unit, variant) = ("u".into(), "on".into());
        let exposure = NewExposure { experiment: id, unit, variant, multiple: false, first_at: 1 };
        let (project, name, unit) = (project.into(), "buy".into(), "u".into());
        let metric = NewMetric { project, name, unit, value: 1.0, at: 1, fields: None };
        let mut report = db.report().await.unwrap();
        report.add_exposures(&[exposure]).await.unwrap();
        report.add_metrics("production", &[metric.clone(), metric]).await.unwrap();
        report.commit().await.unwrap();
    };
    add("a").await;
    assert_eq!((db.erase_metrics(9).await.unwrap(), db.erase_exposures(9).await.unwrap()), (0, 0));
    let mut tx = db.begin().await.unwrap();
    assert!(tx.claim_project("a").await.unwrap());
    tx.delete_project("a").await.unwrap();
    tx.commit().await.unwrap();
    assert!(!exists(&*db, "a").await);
    for left in [1, 1, 0] {
        assert_eq!(db.erase_metrics(1).await.unwrap(), left);
    }
    assert_eq!(db.erase_exposures(9).await.unwrap(), 1);
}

/// Whoever adds something to an environment while it is deleted hears that it is gone.
#[tokio::test]
async fn an_environment_can_be_deleted_while_somebody_uses_it() {
    let (db, _own) = prepared().await;
    let edge_key = async |n: u8| {
        let mut tx = db.begin().await?;
        let key = NewEdgeKey {
            id: Uuid::new_v4(),
            environment: "development",
            name: "",
            hash: &[n],
            hint: "",
            created_by: "",
        };
        tx.insert_edge_key(&key).await?;
        tx.commit().await
    };
    let status = async |n: u8| {
        let status = EdgeStatus {
            environment: "development".into(),
            instance: n.to_string(),
            version: String::new(),
            revisions: BTreeMap::new(),
            last_error: String::new(),
        };
        db.save_status(&status).await
    };
    // Whoever deletes the environment may not know the project.
    let sdk_key = async |n: u8| {
        let name = format!("new-{n}");
        let mut tx = db.begin().await?;
        tx.insert_project(&project(&name)).await?;
        tx.commit().await?;
        let mut tx = db.begin().await?;
        tx.lock_project(&name).await?;
        let key = NewSdkKey {
            id: Uuid::new_v4(),
            project: &name,
            environment: "development",
            kind: "server",
            name: "",
            hash: &[n],
            hint: "",
            created_by: "",
        };
        tx.insert_sdk_key(&key).await?;
        tx.commit().await
    };
    let add = async |n: u8| match n % 3 {
        0 => edge_key(n).await,
        1 => status(n).await,
        _ => sdk_key(n).await,
    };
    let delete = async {
        tokio::time::sleep(Duration::from_millis(30)).await;
        let mut tx = db.begin().await?;
        tx.environment("development").await?;
        tx.delete_environment("development").await?;
        tx.commit().await
    };
    let added = futures::stream::iter(0..150).map(add).buffer_unordered(4).collect::<Vec<_>>();
    let (deleted, added) = tokio::join!(delete, added);
    deleted.unwrap();
    for result in added {
        assert!(matches!(result, Ok(()) | Err(Error::ForeignKey(_))), "{result:?}");
    }
    assert!(db.list_edge_keys().await.unwrap().is_empty());
    assert!(db.edges().await.unwrap().is_empty());
}

/// Both would delete the same rows.
#[tokio::test]
async fn an_environment_can_be_deleted_while_somebody_revokes_something_in_it() {
    let (db, _own) = prepared().await;
    let (key, token) = (Uuid::new_v4(), Uuid::new_v4());
    let mut tx = db.begin().await.unwrap();
    let new = NewEdgeKey {
        id: key,
        environment: "development",
        name: "",
        hash: b"key",
        hint: "",
        created_by: "",
    };
    tx.insert_edge_key(&new).await.unwrap();
    let role = NewRole {
        organization: OPERATOR,
        user_id: None,
        group_name: Some("staff"),
        role: "editor",
        project: None,
        environment: Some("development"),
    };
    let role = tx.insert_role(&role).await.unwrap().id;
    let new = NewToken {
        id: token,
        organization: OPERATOR,
        name: "",
        hash: b"token",
        hint: "",
        role: "editor",
        project: None,
        environment: Some("development"),
        created_by: "",
        owner: Some("user:x"),
        expires_in_days: None,
        permissions: None,
    };
    tx.insert_token(&new).await.unwrap();
    tx.commit().await.unwrap();

    let mut revoking = db.begin().await.unwrap();
    revoking.edge_key(key).await.unwrap();
    revoking.role(OPERATOR, role).await.unwrap();
    revoking.token(OPERATOR, token).await.unwrap();
    let revoke = async {
        tokio::time::sleep(WHILE).await;
        revoking.delete_edge_key(key).await?;
        revoking.delete_role(role).await?;
        revoking.delete_token(token).await?;
        revoking.commit().await
    };
    let delete = async {
        let mut tx = db.begin().await?;
        tx.delete_environment("development").await?;
        tx.commit().await
    };
    let (revoked, deleted) = tokio::join!(revoke, delete);
    revoked.unwrap();
    deleted.unwrap();
}

#[tokio::test]
async fn roles_of_an_organization_are_replaced_counted_and_deleted_with_it() {
    let (db, _own) = prepared().await;
    let person = Uuid::new_v4();
    let mut tx = db.begin().await.unwrap();
    let user = NewUser { id: person, username: "eva", display_name: "", password_hash: "x" };
    tx.insert_user(&user).await.unwrap();
    tx.insert_organization("acme", "", false, person).await.unwrap();
    let role = |description, permissions| NewCustomRole {
        organization: "acme",
        name: "billing",
        description,
        permissions,
        updated_by: "eva",
    };
    let first = json!(["audit_read"]);
    tx.save_custom_role(&role("one", &first)).await.unwrap();
    // The same name replaces what was there.
    let second = json!(["audit_read", "tokens_manage"]);
    tx.save_custom_role(&role("two", &second)).await.unwrap();
    let found = tx.defined_roles("acme").await.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].description.as_str(), &found[0].permissions), ("two", &second));
    // Nobody else sees it.
    assert!(tx.defined_roles(OPERATOR).await.unwrap().is_empty());
    assert_eq!(db.custom_roles("acme").await.unwrap().len(), 0, "not committed");
    // Whoever has it is counted, by name only.
    assert_eq!(tx.count_custom_role_holders("acme", "billing").await.unwrap(), 0);
    let held = NewRole {
        organization: "acme",
        user_id: Some(person),
        group_name: None,
        role: "c:billing",
        project: None,
        environment: None,
    };
    tx.insert_role(&held).await.unwrap();
    assert_eq!(tx.count_custom_role_holders("acme", "billing").await.unwrap(), 1);
    assert_eq!(tx.count_custom_role_holders("acme", "billing2").await.unwrap(), 0);
    tx.commit().await.unwrap();
    assert_eq!(db.custom_roles("acme").await.unwrap().len(), 1);
    // A role of the program is not a custom one, and a missing one is not deleted.
    let mut tx = db.begin().await.unwrap();
    assert!(!tx.delete_custom_role("acme", "missing").await.unwrap());
    tx.lock_organization("acme").await.unwrap();
    tx.delete_organization("acme").await.unwrap();
    tx.commit().await.unwrap();
    assert!(db.custom_roles("acme").await.unwrap().is_empty());
}

/// It is not among the projects that whoever deletes the organization has claimed.
#[tokio::test]
async fn an_organization_can_be_deleted_with_a_project_that_is_new() {
    let (db, _own) = prepared().await;
    let mut tx = db.begin().await.unwrap();
    let person = Uuid::new_v4();
    let user = NewUser { id: person, username: "eva", display_name: "", password_hash: "x" };
    tx.insert_user(&user).await.unwrap();
    tx.insert_organization("acme", "", false, person).await.unwrap();
    tx.commit().await.unwrap();
    let mut deleting = db.begin().await.unwrap();
    deleting.claim_projects_of("acme").await.unwrap();
    let mut tx = db.begin().await.unwrap();
    let new = NewProject { key: "acme.new", name: "", description: "", organization: "acme" };
    tx.insert_project(&new).await.unwrap();
    tx.commit().await.unwrap();
    let mut using = db.begin().await.unwrap();
    assert!(using.lock_project("acme.new").await.unwrap());
    let use_it = async {
        tokio::time::sleep(WHILE).await;
        let key = NewSdkKey {
            id: Uuid::new_v4(),
            project: "acme.new",
            environment: "development",
            kind: "server",
            name: "",
            hash: b"key",
            hint: "",
            created_by: "",
        };
        using.insert_sdk_key(&key).await?;
        using.commit().await
    };
    let delete = async {
        deleting.lock_organization("acme").await?;
        deleting.delete_organization("acme").await?;
        deleting.commit().await
    };
    let (used, deleted) = tokio::join!(use_it, delete);
    used.unwrap();
    deleted.unwrap();
    assert!(!exists(&*db, "acme.new").await);
}

#[tokio::test]
async fn an_environment_that_exists_is_found_at_once() {
    let (db, _own) = prepared().await;
    let mut report = db.report().await.unwrap();
    let (project, flag, variant) = ("a".into(), "f".into(), "on".into());
    report.add_usage("production", &[NewUsage { project, flag, variant, count: 1 }]).await.unwrap();
    let mut tx = db.begin().await.unwrap();
    let new = NewEnvironment { key: "production", name: "", protected: false, position: 0 };
    let known = timeout(SOON, tx.insert_environment(&new)).await.unwrap();
    assert!(matches!(known, Err(Error::Unique(_))), "{known:?}");
}

/// Some engines delete them at once, others later.
#[tokio::test]
async fn events_of_a_deleted_environment_are_erased() {
    let (db, direct, _own) = database::create().await;
    let create = async || {
        let mut tx = db.begin().await.unwrap();
        let new = NewEnvironment { key: "e", name: "e", protected: false, position: 0 };
        tx.insert_environment(&new).await.unwrap();
        tx.commit().await.unwrap();
    };
    let add = async |count: usize| {
        let (project, name, unit) = ("a".into(), "buy".into(), "u".into());
        let metric = NewMetric { project, name, unit, value: 1.0, at: 1, fields: None };
        let mut report = db.report().await.unwrap();
        report.add_metrics("e", &vec![metric; count]).await?;
        report.commit().await?;
        let (project, flag, variant) = ("a".into(), "f".into(), "on".into());
        let mut report = db.report().await.unwrap();
        report.add_usage("e", &[NewUsage { project, flag, variant, count: count as i64 }]).await?;
        report.commit().await
    };
    let used = async || {
        let usage = db.usage("a", "f").await.unwrap();
        usage.iter().map(|usage| usage.count).collect::<Vec<_>>()
    };
    let mut tx = db.begin().await.unwrap();
    tx.insert_project(&project("a")).await.unwrap();
    let flag = json!({ "key": "f", "type": "boolean", "variants": { "on": true } });
    tx.insert_flag("a", &serde_json::from_value(flag).unwrap()).await.unwrap();
    tx.commit().await.unwrap();
    create().await;
    add(3).await.unwrap();
    let mut tx = db.begin().await.unwrap();
    tx.environment("e").await.unwrap();
    tx.delete_environment("e").await.unwrap();
    tx.commit().await.unwrap();
    let late = add(1).await;
    assert!(matches!(late, Err(Error::ForeignKey(_))), "{late:?}");
    let usage =
        [NewUsage { project: "a".into(), flag: "f".into(), variant: "on".into(), count: 1 }];
    let late = db.report().await.unwrap().add_usage("e", &usage).await;
    assert!(matches!(late, Err(Error::ForeignKey(_))), "{late:?}");
    assert!(used().await.is_empty());
    assert_eq!(db.flags("a").await.unwrap()[0].last_evaluated, None);
    // The events of a new one with the same key stay.
    create().await;
    add(2).await.unwrap();
    while db.erase_metrics(1).await.unwrap() > 0 {}
    assert_eq!(direct.number("select count(*) from metric_events").await, 2);
    assert_eq!(used().await, [2]);
    assert!(db.flags("a").await.unwrap()[0].last_evaluated.is_some());
    // Also without a new one.
    let mut tx = db.begin().await.unwrap();
    tx.delete_environment("e").await.unwrap();
    tx.commit().await.unwrap();
    while db.erase_metrics(1).await.unwrap() > 0 {}
    for query in ["select count(*) from metric_events", "select count(*) from usage"] {
        // The name of the table is reserved in MySQL.
        let query = match database::engine() {
            database::Engine::MySql => query.replace("usage", "`usage`"),
            _ => query.into(),
        };
        assert_eq!(direct.number(&query).await, 0, "{query}");
    }
}

#[tokio::test]
async fn everything_outdated_can_be_removed() {
    let (db, _own) = prepared().await;
    let mut tx = db.begin().await.unwrap();
    let id = Uuid::new_v4();
    let user = NewUser { id, username: "eva", display_name: "Eva", password_hash: "x" };
    tx.insert_user(&user).await.unwrap();
    for (hash, hours) in [(&b"ended"[..], -1), (b"current", 1)] {
        let session =
            NewSession { hash, person: id, password_hash: None, external_id: None, hours };
        assert!(tx.start_session(&session).await.unwrap());
    }
    tx.commit().await.unwrap();
    assert!(db.session(b"ended", None).await.unwrap().is_none());
    for outdated in Outdated::ALL {
        let removed = db.remove(outdated).await.unwrap();
        assert_eq!(removed, u64::from(outdated == Outdated::Sessions), "{outdated:?}");
    }
    assert_eq!(db.session(b"current", None).await.unwrap().unwrap().username, "eva");
}

/// The change ends all sessions, and does not know of one that starts at this moment.
#[tokio::test]
async fn a_changed_account_starts_no_session() {
    let (db, _own) = prepared().await;
    let person = Uuid::new_v4();
    let mut tx = db.begin().await.unwrap();
    let user = NewUser { id: person, username: "eva", display_name: "", password_hash: "old" };
    tx.insert_user(&user).await.unwrap();
    tx.commit().await.unwrap();
    let start = async |hash: &[u8], password_hash: Option<&str>| {
        let mut tx = db.begin().await.unwrap();
        let session = NewSession { hash, person, password_hash, external_id: None, hours: 1 };
        let started = tx.start_session(&session).await.unwrap();
        tx.commit().await.unwrap();
        started
    };
    assert!(start(b"1", Some("old")).await);
    let mut changing = db.begin().await.unwrap();
    changing.update_user(person, None, Some("new")).await.unwrap();
    changing.end_sessions_of(person).await.unwrap();
    let change = async {
        tokio::time::sleep(WHILE).await;
        changing.commit().await.unwrap();
    };
    let (started, ()) = tokio::join!(start(b"2", Some("old")), change);
    assert!(!started, "with the old password");
    assert!(start(b"3", Some("new")).await);
    // Of a directory, which has no password here.
    assert!(start(b"4", None).await);

    let mut tx = db.begin().await.unwrap();
    tx.update_user(person, Some(true), None).await.unwrap();
    tx.commit().await.unwrap();
    assert!(!start(b"5", Some("new")).await && !start(b"6", None).await, "disabled");
}

#[tokio::test]
async fn a_statement_ends_in_time() {
    let (db, _own) = prepared().await;
    let mut holder = db.begin().await.unwrap();
    assert!(holder.lock_project("a").await.unwrap());
    let mut tx = db.begin().await.unwrap();
    tx.limit_time(WHILE).await.unwrap();
    let late = timeout(SOON, tx.lock_project("a")).await.unwrap();
    assert!(matches!(late, Err(Error::Unavailable(_))), "{late:?}");
    drop(tx);
    holder.rollback().await.unwrap();
    // The limit does not stay with the connection.
    let mut holder = db.begin().await.unwrap();
    assert!(holder.lock_project("a").await.unwrap());
    let mut others = vec![];
    for _ in 0..3 {
        others.push(db.begin().await.unwrap());
    }
    for tx in &mut others {
        assert!(timeout(WHILE * 2, tx.lock_project("a")).await.is_err(), "still waits");
    }
}

#[tokio::test]
async fn a_snapshot_that_is_gone_is_no_error() {
    let (db, _own) = prepared().await;
    let (environment, project) = ("production".into(), "a".into());
    let gone = Published { environment, project, revision: 1 };
    assert!(db.snapshot(&gone).await.unwrap().is_none());
    assert!(db.published().await.unwrap().is_empty() && db.edge_keys().await.unwrap().is_empty());
}

#[tokio::test]
async fn an_edge_can_say_anything() {
    let (db, _own) = prepared().await;
    let mut tx = db.begin().await.unwrap();
    let snapshot = NewSnapshot {
        project: "a",
        environment: "production",
        revision: 1,
        schema_version: 1,
        checksum: b"",
        content: b"",
    };
    tx.insert_snapshot(&snapshot).await.unwrap();
    tx.commit().await.unwrap();
    // The longest name that a report can have.
    let faulty = "\u{1f680}".repeat(200);
    // The second report replaces the first one.
    for (instance, revision) in [("good", 9), ("good", 1), (&faulty, u64::MAX)] {
        let status = EdgeStatus {
            environment: "production".into(),
            instance: instance.into(),
            version: "1".into(),
            revisions: [("a".into(), revision)].into(),
            last_error: String::new(),
        };
        db.save_status(&status).await.unwrap();
    }
    let edges = db.edges().await.unwrap();
    let revisions: Vec<u64> = edges.iter().map(|edge| edge.revisions["a"]).collect();
    assert_eq!(revisions, [1, u64::MAX]);
    let counts = db.edge_counts().await.unwrap();
    let production = counts.iter().find(|c| c.environment == "production").unwrap();
    assert_eq!((counts.len(), production.online, production.behind), (2, 2, 1));
}

/// A directory group is a member only with exactly the same name.
#[tokio::test]
async fn directory_groups_are_compared_exactly() {
    let (db, _own) = prepared().await;
    let sign_in = async |provider: &str, name: &str, groups: &[&str]| {
        let groups: Vec<String> = groups.iter().map(|&group| group.into()).collect();
        let identity = NewIdentity {
            provider,
            external_id: name,
            username: name,
            display_name: name,
            groups: &groups,
        };
        db.save_identity(&identity).await.unwrap().0
    };
    let eva = sign_in("ldap", "eva", &["others"]).await;
    assert_eq!(sign_in("ldap", "eva", &["staff", "admins"]).await, eva, "the same account");
    assert_ne!(sign_in("ldap", "Eva", &[]).await, eva);
    let similar = [
        sign_in("ldap", "upper", &["Admins"]).await,
        sign_in("ldap", "space", &["admins "]).await,
        sign_in("ldap", "accent", &["\u{e1}dmins"]).await,
        sign_in("ldap", "part", &["admin", "admins,staff"]).await,
        sign_in("github", "public", &["admins"]).await,
    ];
    let mut tx = db.begin().await.unwrap();
    let role = NewRole {
        organization: OPERATOR,
        user_id: None,
        group_name: Some("admins"),
        role: "admin",
        project: None,
        environment: None,
    };
    tx.insert_role(&role).await.unwrap();
    // The same once more changes nothing, and does not end the transaction.
    tx.ensure_role(&role).await.unwrap();
    assert_eq!(tx.count_administrators(OPERATOR).await.unwrap(), 1);
    let mut check = async |person: Uuid| {
        let principal = format!("user:{person}");
        let belongs = tx.belongs_to(person, OPERATOR).await.unwrap();
        let administers = tx.is_administrator(&principal, OPERATOR, None, None).await.unwrap();
        assert_eq!(belongs, administers);
        belongs
    };
    assert!(check(eva).await);
    for person in similar {
        assert!(!check(person).await);
    }
    tx.commit().await.unwrap();
    assert_eq!(db.grants(eva, OPERATOR).await.unwrap().len(), 1);
    assert!(db.grants(similar[0], OPERATOR).await.unwrap().is_empty());
}

/// Transactions that keep the order of `Locks` never fail because of each other.
#[tokio::test]
async fn work_at_the_same_moment_does_not_fail() {
    let (db, _own) = prepared().await;
    let person = Uuid::new_v4();
    let mut tx = db.begin().await.unwrap();
    let user = NewUser { id: person, username: "eva", display_name: "", password_hash: "x" };
    tx.insert_user(&user).await.unwrap();
    tx.commit().await.unwrap();
    let work = async |n: u8| {
        // Some of the same kind and some of another one at a time.
        let kind = n / 3 % 6;
        if kind == 4 {
            let mut report = db.report().await?;
            report.keep_projects(&["a", "b"]).await?;
            report.stored_today(&["a", "b"]).await?;
            report.count_stored(&[("a".into(), 1), ("b".into(), 1)].into()).await?;
            return report.commit().await;
        }
        let mut tx = db.begin().await?;
        match kind {
            0 => {
                // Often in one that is deleted at this moment.
                let session = NewSession {
                    hash: &[n],
                    person,
                    password_hash: None,
                    external_id: None,
                    hours: 1,
                };
                assert!(tx.start_session(&session).await?);
            }
            1 => {
                tx.lock_organization(OPERATOR).await?;
                tx.update_organization(OPERATOR, Some(&n.to_string()), None).await?;
            }
            2 => {
                let key = format!("p{n}");
                tx.keep_project(&key).await?;
                tx.lock_organization(OPERATOR).await?;
                tx.insert_project(&project(&key)).await?;
            }
            5 => {
                // Somebody creates an organization, works in it, and deletes it.
                let key = format!("o{n}");
                tx.insert_organization(&key, "", false, person).await?;
                let role = NewRole {
                    organization: &key,
                    user_id: Some(person),
                    group_name: None,
                    role: "admin",
                    project: None,
                    environment: None,
                };
                tx.insert_role(&role).await?;
                tx.enter_organization(&[1], &key).await?;
                tx.commit().await?;
                tx = db.begin().await?;
                tx.claim_projects_of(&key).await?;
                tx.lock_organization(&key).await?;
                tx.delete_organization(&key).await?;
            }
            _ => {
                assert!(tx.lock_project("a").await?);
                tx.lock_organization(OPERATOR).await?;
                tx.update_project("b", Some(&n.to_string()), None).await?;
            }
        }
        tx.commit().await
    };
    let done = futures::stream::iter(0..216).map(work).buffer_unordered(5).collect::<Vec<_>>();
    for result in timeout(SOON * 6, done).await.unwrap() {
        result.unwrap();
    }
    let mut report = db.report().await.unwrap();
    assert_eq!(report.stored_today(&["a", "b"]).await.unwrap()["b"], 36);
}

/// Applications receive exactly the number that somebody has entered.
#[tokio::test]
async fn numbers_do_not_change() {
    let (db, _own) = prepared().await;
    let numbers = json!({ "on": [0.9092974268256817, 5e-324, f64::MAX, -0.1, u64::MAX, i64::MIN] });
    let variants: BTreeMap<_, _> = serde_json::from_value(numbers.clone()).unwrap();
    let flag = json!({ "key": "f", "type": "object", "variants": numbers, "metadata": numbers });
    let flag = serde_json::from_value(flag).unwrap();
    let config = json!({ "enabled": true, "fallthrough": { "variant": "on" }, "custom": numbers });
    let config: FlagConfig = serde_json::from_value(config).unwrap();
    let change = json!({ "kind": "flag_config", "flag": "f", "environment": "production",
                         "config": config, "version": 0 });
    let change = serde_json::from_value(change).unwrap();
    let id = Uuid::new_v4();

    let mut tx = db.begin().await.unwrap();
    tx.insert_flag("a", &flag).await.unwrap();
    tx.save_config("a", "f", "production", &config, "x").await.unwrap();
    let request = NewRequest {
        id,
        project: "a",
        title: "",
        changes: &[change],
        author_id: "x",
        person: None,
        author: "x",
        apply_in_seconds: None,
        series: None,
    };
    tx.insert_request(&request).await.unwrap();
    let (before, after) = (Some(numbers.clone()), Some(numbers.clone()));
    let entry =
        AuditEntry { actor: "x", action: "x", target: "x", before, after, ..Default::default() };
    tx.append(OPERATOR, entry, None).await.unwrap();

    let stored = tx.flag("a", "f").await.unwrap().unwrap();
    assert_eq!((&stored.variants, &stored.metadata), (&numbers, &numbers));
    let update = FlagUpdate { variants: Some(variants.clone()), ..Default::default() };
    tx.update_flag("a", "f", &update).await.unwrap();
    assert_eq!(tx.variants("a", "f").await.unwrap().unwrap(), variants);
    let stored = tx.config("a", "f", "production").await.unwrap().unwrap().config;
    assert_eq!(stored.custom.as_ref(), Some(&numbers));
    let request = tx.open_request("a", id).await.unwrap().unwrap();
    assert_eq!(serde_json::to_value(&request.changes).unwrap()[0]["config"]["custom"], numbers);
    tx.commit().await.unwrap();
    let filter = AuditFilter {
        access: true,
        organization: OPERATOR,
        project: None,
        target: None,
        environment: None,
        within: None,
        before: None,
        limit: 1,
    };
    let entry = serde_json::to_value(&db.audit(&filter).await.unwrap()[0]).unwrap();
    assert_eq!((&entry["before"], &entry["after"]), (&numbers, &numbers));
}

#[tokio::test]
async fn the_audit_log_can_leave_out_environments() {
    let (db, _own) = prepared().await;
    let mut tx = db.begin().await.unwrap();
    for environment in [Some("production"), Some("development"), None, Some("production")] {
        let entry = AuditEntry {
            actor: "x",
            action: "x",
            target: environment.unwrap_or("none"),
            environment,
            ..Default::default()
        };
        tx.append(OPERATOR, entry, None).await.unwrap();
    }
    tx.commit().await.unwrap();
    let found = async |within: Option<&[&str]>, limit| {
        let filter = AuditFilter {
            access: true,
            organization: OPERATOR,
            project: None,
            target: None,
            environment: None,
            within,
            before: None,
            limit,
        };
        let entries = db.audit(&filter).await.unwrap().into_iter().map(|e| e.target);
        entries.collect::<Vec<_>>()
    };
    assert_eq!(found(Some(&["development"]), 10).await, ["none", "development"]);
    // The limit counts only what is shown.
    assert_eq!(found(Some(&["development"]), 2).await, ["none", "development"]);
    assert_eq!(found(Some(&["Development"]), 10).await, ["none"]);
    assert_eq!(found(Some(&[]), 10).await, ["none"]);
    assert_eq!(found(None, 10).await.len(), 4);
}

/// Also while the tables are small, when an engine may read all of their rows.
#[tokio::test]
async fn reports_of_different_projects_do_not_wait() {
    let (db, _own) = prepared().await;
    let mut report = db.report().await.unwrap();
    report.stored_today(&["a", "b"]).await.unwrap();
    report.commit().await.unwrap();
    let mut reports = vec![db.report().await.unwrap(), db.report().await.unwrap()];
    for (report, project) in reports.iter_mut().zip(["a", "b"]) {
        let projects = [project];
        let stored = timeout(SOON, report.stored_today(&projects)).await.expect("does not wait");
        assert_eq!(stored.unwrap()[project], 0);
    }
    for (report, project) in reports.iter_mut().zip(["a", "b"]) {
        let added = [(project.into(), 1)].into();
        timeout(SOON, report.count_stored(&added)).await.expect("does not wait").unwrap();
    }
    for report in reports {
        report.commit().await.unwrap();
    }
}

/// Another edge, with a project that a large report does not name.
async fn does_not_wait(db: &dyn Database, usage: NewUsage, requests: NewRequests) {
    let mut small = db.report().await.unwrap();
    timeout(SOON, small.keep_projects(&["a"])).await.expect("keeping waits").unwrap();
    timeout(SOON, small.stored_today(&["a"])).await.expect("counting waits").unwrap();
    let rows = [usage];
    timeout(SOON, small.add_usage("production", &rows)).await.expect("usage waits").unwrap();
    let rows = [requests];
    timeout(SOON, small.add_requests(&rows)).await.expect("requests wait").unwrap();
    small.commit().await.unwrap();
}

/// SQL Server may lock a whole table after some thousands of rows of one statement, unless
/// the table forbids it.
#[tokio::test]
async fn a_large_report_does_not_stop_the_others() {
    let (db, _own) = prepared().await;
    let keys: Vec<String> = (0..6_000).map(|n| format!("p{n:04}")).collect();
    let mut tx = db.begin().await.unwrap();
    for key in &keys {
        tx.insert_project(&project(key)).await.unwrap();
    }
    tx.commit().await.unwrap();
    let usage = |project: &String| NewUsage {
        project: project.clone(),
        flag: "f".into(),
        variant: "on".into(),
        count: 1,
    };
    let requests = |project: &String| NewRequests {
        organization: OPERATOR.into(),
        project: project.clone(),
        count: 1,
    };

    // The first report of a day adds the rows, and the next ones change them.
    let mut first = db.report().await.unwrap();
    let asked: Vec<&str> = keys.iter().map(String::as_str).collect();
    first.keep_projects(&asked).await.unwrap();
    first.stored_today(&asked).await.unwrap();
    let rows: Vec<NewUsage> = keys.iter().map(usage).collect();
    first.add_usage("production", &rows).await.unwrap();
    let rows: Vec<NewRequests> = keys.iter().map(requests).collect();
    first.add_requests(&rows).await.unwrap();

    // While it adds the rows of a day, and while the next one changes them.
    let other = "a".to_owned();
    does_not_wait(&*db, usage(&other), requests(&other)).await;
    first.commit().await.unwrap();

    let mut large = db.report().await.unwrap();
    let asked: Vec<&str> = keys.iter().map(String::as_str).collect();
    large.keep_projects(&asked).await.unwrap();
    large.stored_today(&asked).await.unwrap();
    let rows: Vec<NewUsage> = keys.iter().map(usage).collect();
    large.add_usage("production", &rows).await.unwrap();
    let rows: Vec<NewRequests> = keys.iter().map(requests).collect();
    large.add_requests(&rows).await.unwrap();

    does_not_wait(&*db, usage(&other), requests(&other)).await;
    large.commit().await.unwrap();
}

/// A faulty edge must not cost the others in its report.
#[tokio::test]
async fn a_name_that_no_project_can_have_is_left_out() {
    let (db, _own) = prepared().await;
    let count = |project: String| RequestCount { project, count: 2 };
    let request = ReportEventsRequest {
        requests: vec![count("a\0".into()), count("x".repeat(5_000)), count("a".into())],
        ..Default::default()
    };
    events::store(&*db, Uuid::new_v4(), "production", request).await.unwrap();
    // Two days, as midnight may pass meanwhile.
    let stored = db.requests(OPERATOR, 2).await.unwrap();
    assert_eq!(stored.iter().map(|day| day.count).sum::<i64>(), 2);
}

/// Also while the table is small, when an engine may read all of it.
#[tokio::test]
async fn a_report_keeps_only_the_projects_it_names() {
    let (db, _own) = prepared().await;
    let mut report = db.report().await.unwrap();
    assert_eq!(report.keep_projects(&["a"]).await.unwrap().len(), 1);
    let mut other = db.begin().await.unwrap();
    timeout(SOON, other.lock_project("b")).await.expect("does not wait").unwrap();
    timeout(SOON, other.delete_project("b")).await.expect("does not wait").unwrap();
    other.commit().await.unwrap();
    report.commit().await.unwrap();
}

/// A busy edge names thousands. Only they are kept, and nobody else waits.
#[tokio::test]
async fn a_report_can_name_thousands_of_projects() {
    let (db, _own) = prepared().await;
    // More than the locks after which an engine may lock a whole table instead.
    let keys: Vec<String> = (0..6_000).map(|n| format!("p{n:04}")).collect();
    let mut tx = db.begin().await.unwrap();
    for key in &keys {
        tx.insert_project(&project(key)).await.unwrap();
    }
    tx.commit().await.unwrap();

    let mut asked: Vec<&str> = keys.iter().map(String::as_str).collect();
    asked.extend(["P0000", "gone", "p0001 "]);
    asked.sort_unstable();
    let mut report = db.report().await.unwrap();
    let started = std::time::Instant::now();
    let owners = report.keep_projects(&asked).await.unwrap();
    eprintln!("kept {} projects in {:?}", owners.len(), started.elapsed());
    assert!(owners.keys().eq(keys.iter()), "{}", owners.len());
    assert!(owners.values().all(|owner| owner == OPERATOR));
    let kept: Vec<&str> = owners.keys().map(String::as_str).collect();
    assert_eq!(report.stored_today(&kept).await.unwrap().len(), keys.len());
    let added = keys.iter().enumerate().map(|(n, key)| (key.clone(), n as i64)).collect();
    report.count_stored(&added).await.unwrap();
    report.count_stored(&added).await.unwrap();
    let stored = report.stored_today(&kept).await.unwrap();
    assert!(added.iter().all(|(key, n)| stored[key] == 2 * n));

    // Projects that the report does not name are free.
    let mut other = db.begin().await.unwrap();
    timeout(SOON, other.lock_project("a")).await.expect("does not wait").unwrap();
    timeout(SOON, other.delete_project("a")).await.expect("does not wait").unwrap();
    other.commit().await.unwrap();
    // Those that it names stay until it ends.
    let mut deletion = db.begin().await.unwrap();
    let mut claim = std::pin::pin!(deletion.claim_project("p5999"));
    assert!(timeout(WHILE, &mut claim).await.is_err(), "the report keeps it");
    report.commit().await.unwrap();
    assert!(timeout(SOON, claim).await.expect("does not wait").unwrap());
}

/// This may take long, and nobody has to wait for the other one.
#[tokio::test]
async fn old_events_are_removed_while_somebody_changes_their_project() {
    let (db, _own) = prepared().await;
    let person = Uuid::new_v4();
    let mut tx = db.begin().await.unwrap();
    let user = NewUser { id: person, username: "eva", display_name: "", password_hash: "x" };
    tx.insert_user(&user).await.unwrap();
    tx.insert_organization("acme", "", false, person).await.unwrap();
    let hosted = NewProject { organization: "acme", ..project("hosted") };
    tx.insert_project(&hosted).await.unwrap();
    tx.commit().await.unwrap();
    let mut report = db.report().await.unwrap();
    for key in ["a", "hosted"] {
        let experiment = experiment(&*db, key).await;
        let exposure = |unit: &str, first_at| NewExposure {
            experiment,
            unit: unit.into(),
            variant: "on".into(),
            multiple: false,
            first_at,
        };
        let metric = |at| NewMetric {
            project: key.into(),
            name: "buy".into(),
            unit: "u".into(),
            value: 1.0,
            at,
            fields: None,
        };
        let recent = 4_000_000_000_000;
        report.add_exposures(&[exposure("old", 1), exposure("new", recent)]).await.unwrap();
        report.add_metrics("production", &[metric(1), metric(recent)]).await.unwrap();
    }
    report.commit().await.unwrap();

    let mut tx = db.begin().await.unwrap();
    assert!(tx.claim_project("hosted").await.unwrap());
    tx.experiment("hosted", "e").await.unwrap().unwrap();
    for outdated in [Outdated::Metrics, Outdated::Exposures] {
        // Those of the operator stay.
        let removed = timeout(SOON, db.remove(outdated)).await.expect("does not wait").unwrap();
        assert_eq!(removed, 1, "{outdated:?}");
        assert_eq!(db.remove(outdated).await.unwrap(), 0, "{outdated:?}");
    }
    tx.commit().await.unwrap();
}

/// A database sorts them in a memory of limited size.
#[tokio::test]
async fn large_rows_can_be_listed() {
    let (db, _own) = prepared().await;
    let text = "x".repeat(400_000);
    let mut tx = db.begin().await.unwrap();
    for n in 0..20 {
        let request = NewRequest {
            id: Uuid::new_v4(),
            project: "a",
            title: &text,
            changes: &[],
            author_id: "x",
            person: None,
            author: "x",
            apply_in_seconds: None,
            series: None,
        };
        tx.insert_request(&request).await.unwrap();
        let after = Some(serde_json::json!(text));
        let entry =
            AuditEntry { actor: "x", action: "x", target: "x", after, ..Default::default() };
        tx.append(OPERATOR, entry, None).await.unwrap();
        let key = format!("p{n}");
        let project = NewProject { description: &text, ..project(&key) };
        tx.insert_project(&project).await.unwrap();
    }
    tx.commit().await.unwrap();
    assert_eq!(db.change_requests("a").await.unwrap().len(), 20);
    assert_eq!(db.projects(OPERATOR).await.unwrap().len(), 22);
    let filter = AuditFilter {
        access: true,
        organization: OPERATOR,
        project: None,
        target: None,
        environment: None,
        within: None,
        before: None,
        limit: 100,
    };
    // As many as fit into 4 MiB.
    assert_eq!(db.audit(&filter).await.unwrap().len(), 10);
}

const LEASE: Duration = Duration::from_secs(60);
const TERMS: Terms<'static> = Terms { lease: LEASE, patience_days: 3, without: &[] };

fn message(webhook: Uuid, data: &serde_json::Value) -> NewDelivery<'_> {
    NewDelivery { webhook, message: Uuid::new_v4(), event: "flag.update", data }
}

async fn webhook(db: &dyn Database, name: &str, messages: usize) -> Uuid {
    webhook_of(db, OPERATOR, name, messages).await
}

async fn webhook_of(db: &dyn Database, organization: &str, name: &str, messages: usize) -> Uuid {
    let id = Uuid::new_v4();
    let settings =
        WebhookSettings { name, url: "https://a", events: &[], projects: &[], enabled: true };
    let (secret, created_by) = ("whsec_", "x");
    let mut tx = db.begin().await.unwrap();
    let webhook = NewWebhook { id, organization, settings, secret, created_by };
    tx.insert_webhook(&webhook).await.unwrap();
    for number in 0..messages {
        let data = json!({ "number": number });
        tx.insert_delivery(&message(id, &data)).await.unwrap();
    }
    tx.commit().await.unwrap();
    id
}

fn attempt(delivered: bool, again_in: Option<Duration>) -> Attempt {
    Attempt { delivered, status: Some(200), problem: None, again_in, pause: Duration::ZERO }
}

async fn settle(db: &dyn Database, claim: &Claim, attempt: Attempt) -> bool {
    let mut tx = db.begin().await.unwrap();
    let valid = tx.settle(claim, &attempt).await.unwrap();
    tx.commit().await.unwrap();
    valid
}

#[tokio::test]
async fn a_webhook_gets_one_message_after_the_other() {
    let (db, _own) = prepared().await;
    webhook(&*db, "a", 3).await;
    webhook(&*db, "b", 3).await;
    // Many replicas at the same moment.
    let claims = futures::future::join_all((0..8).map(|_| db.claim(&TERMS))).await;
    let mut claims: Vec<_> = claims.into_iter().filter_map(Result::unwrap).collect();
    while let Some(claim) = db.claim(&TERMS).await.unwrap() {
        claims.push(claim);
    }
    claims.sort_by(|a, b| a.name.cmp(&b.name));
    let names: Vec<_> = claims.iter().map(|claim| claim.name.as_str()).collect();
    assert_eq!(names, ["a", "b"]);
    for claim in &claims {
        assert_eq!((&claim.data, claim.attempts), (&json!({ "number": 0 }), 1));
        assert!(!claim.old && !claim.failing_long);
    }
    assert!(settle(&*db, &claims[0], attempt(true, None)).await);
    assert!(!settle(&*db, &claims[0], attempt(false, Some(LEASE))).await, "only once");
    for number in 1..3 {
        let next = db.claim(&TERMS).await.unwrap().unwrap();
        assert_eq!((next.name.as_str(), next.data["number"].as_i64()), ("a", Some(number)));
        assert!(settle(&*db, &next, attempt(true, None)).await);
    }
    // The one that has failed comes later.
    assert!(settle(&*db, &claims[1], attempt(false, Some(LEASE))).await);
    let next = db.claim(&TERMS).await.unwrap().unwrap();
    assert_eq!((next.data["number"].as_i64(), next.failures), (Some(1), 1));
    let list = db.deliveries(OPERATOR, claims[1].webhook).await.unwrap();
    let waiting: Vec<_> = list.iter().map(|d| (d.next_at.is_some(), d.attempts)).collect();
    assert_eq!(waiting, [(true, 0), (true, 1), (true, 1)]);
}

/// The clock of a database can stand still between two statements, and round what it stores.
#[tokio::test]
async fn a_message_that_is_due_does_not_wait() {
    let (db, _own) = prepared().await;
    webhook(&*db, "a", 100).await;
    for number in 0..100 {
        let next = db.claim(&TERMS).await.unwrap();
        let next = next.unwrap_or_else(|| panic!("message {number} is due"));
        assert_eq!(next.data["number"], number);
        assert!(settle(&*db, &next, attempt(true, None)).await);
    }
}

/// The next one can come after weeks, and then a single failure says nothing.
#[tokio::test]
async fn failures_are_forgotten_with_the_last_message() {
    let (db, _own) = prepared().await;
    webhook(&*db, "a", 2).await;
    for (again, failing) in [(None, true), (None, false)] {
        let claim = db.claim(&TERMS).await.unwrap().unwrap();
        assert!(settle(&*db, &claim, attempt(false, again)).await);
        let stored = db.webhooks(OPERATOR).await.unwrap();
        assert_eq!(stored[0].failing_since.is_some(), failing);
    }
}

#[tokio::test]
async fn a_lease_ends() {
    let (db, _own) = prepared().await;
    webhook(&*db, "a", 1).await;
    let lost = db
        .claim(&Terms { lease: Duration::ZERO, patience_days: 0, ..TERMS })
        .await
        .unwrap()
        .unwrap();
    let next = db.claim(&Terms { patience_days: 0, ..TERMS }).await.unwrap().unwrap();
    assert_eq!((next.delivery, next.attempts), (lost.delivery, 2));
    assert!(next.old, "nobody has patience");
    let mut tx = db.begin().await.unwrap();
    assert!(!tx.settle(&lost, &attempt(true, None)).await.unwrap());
    assert!(tx.settle(&next, &attempt(true, None)).await.unwrap());
    tx.commit().await.unwrap();
    assert!(db.claim(&TERMS).await.unwrap().is_none());
}

#[tokio::test]
async fn a_changed_webhook_forgets_what_is_being_sent() {
    let (db, _own) = prepared().await;
    let id = webhook(&*db, "a", 2).await;
    let failed = db.claim(&TERMS).await.unwrap().unwrap();
    assert!(settle(&*db, &failed, attempt(false, Some(LEASE))).await);
    let claim = db.claim(&TERMS).await.unwrap().unwrap();
    let mut tx = db.begin().await.unwrap();
    let (events, projects) = (["flag".to_owned()], ["a".to_owned()]);
    let settings = WebhookSettings {
        name: "b",
        url: "https://b",
        events: &events,
        projects: &projects,
        enabled: true,
    };
    tx.update_webhook(id, &settings).await.unwrap();
    let stored = tx.webhook(OPERATOR, id).await.unwrap();
    assert_eq!(
        (stored.name.as_str(), stored.events, stored.projects),
        ("b", events.into(), projects.into())
    );
    assert!(!tx.settle(&claim, &attempt(true, None)).await.unwrap());
    assert!(matches!(tx.webhook("another", id).await, Err(Error::NotFound)));
    tx.commit().await.unwrap();
    let again = db.claim(&TERMS).await.unwrap().unwrap();
    assert_eq!((again.delivery, again.url.as_str()), (failed.delivery, "https://b"));
    assert_eq!((again.message, again.failures), (failed.message, 0));
    assert!(settle(&*db, &again, attempt(true, None)).await);
    let again = db.claim(&TERMS).await.unwrap().unwrap();
    assert_eq!(again.delivery, claim.delivery);

    let mut tx = db.begin().await.unwrap();
    tx.disable_webhook(id).await.unwrap();
    tx.drop_deliveries(id).await.unwrap();
    assert!(tx.subscriptions(OPERATOR).await.unwrap().is_empty());
    tx.commit().await.unwrap();
    assert!(db.claim(&TERMS).await.unwrap().is_none());
}

#[tokio::test]
async fn organizations_can_be_left_out() {
    let (db, _own) = prepared().await;
    let mut tx = db.begin().await.unwrap();
    let creator = Uuid::new_v4();
    let user = NewUser { id: creator, username: "eva", display_name: "Eva", password_hash: "x" };
    tx.insert_user(&user).await.unwrap();
    tx.insert_organization("acme", "Acme", false, creator).await.unwrap();
    tx.commit().await.unwrap();
    webhook(&*db, "own", 1).await;
    webhook_of(&*db, "acme", "other", 1).await;
    let both = [OPERATOR.to_owned(), "acme".to_owned()];
    assert!(db.claim(&Terms { without: &both, ..TERMS }).await.unwrap().is_none());
    let claim = db.claim(&Terms { without: &both[..1], ..TERMS }).await.unwrap();
    assert_eq!(claim.unwrap().name, "other");
    assert_eq!(db.claim(&TERMS).await.unwrap().unwrap().name, "own");
}

/// Deleting a large organization can take long, and locks its webhooks first.
#[tokio::test]
async fn a_locked_webhook_holds_up_no_other() {
    let (db, _own) = prepared().await;
    let first = webhook(&*db, "a", 1).await;
    webhook(&*db, "b", 1).await;
    let mut long = db.begin().await.unwrap();
    long.webhook(OPERATOR, first).await.unwrap();
    let claim = timeout(SOON, db.claim(&TERMS)).await.unwrap().unwrap().unwrap();
    assert_eq!(claim.name, "b");
    assert!(timeout(SOON, db.claim(&TERMS)).await.unwrap().unwrap().is_none());
    drop(long);
}

#[tokio::test]
async fn one_message_can_go_first() {
    let (db, direct, _own) = database::create().await;
    let id = webhook(&*db, "a", 2).await;
    let claim = db.claim(&TERMS).await.unwrap().unwrap();
    let pause = Attempt { pause: LEASE, ..attempt(false, Some(LEASE)) };
    assert!(settle(&*db, &claim, pause).await);
    assert!(db.claim(&TERMS).await.unwrap().is_none(), "a pause");
    // The others have waited for nearly as long as they are kept.
    let days = i128::from(Outdated::Deliveries.days()) * 24 * 3600 * 1_000_000;
    let now = i128::from(SystemClock.unix_ms()) * 1_000;
    let old = Timestamp::from_unix_micros(now - days).to_string();
    let old = format!("update webhook_deliveries set next_at = '{}'", &old[..19]);
    direct.run(&old).await.unwrap();
    let mut tx = db.begin().await.unwrap();
    let data = json!({});
    let urgent = message(id, &data);
    tx.insert_delivery(&urgent).await.unwrap();
    tx.send_first(id, urgent.message).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(db.claim(&TERMS).await.unwrap().unwrap().message, urgent.message);
    // Still only one at a time.
    let mut tx = db.begin().await.unwrap();
    tx.send_first(id, urgent.message).await.unwrap();
    tx.commit().await.unwrap();
    assert!(db.claim(&TERMS).await.unwrap().is_none());
}

/// A change stores its messages while others are sent.
#[tokio::test]
async fn changes_do_not_wait_for_webhooks() {
    let (db, _own) = prepared().await;
    let id = webhook(&*db, "a", 1).await;
    let mut change = db.begin().await.unwrap();
    change.subscriptions(OPERATOR).await.unwrap();
    let data = json!({});
    change.insert_delivery(&message(id, &data)).await.unwrap();
    let claim = timeout(SOON, db.claim(&TERMS)).await.unwrap().unwrap().unwrap();
    let mut settling = db.begin().await.unwrap();
    assert!(timeout(SOON, settling.settle(&claim, &attempt(true, None))).await.unwrap().unwrap());
    let next = message(id, &data);
    let more = change.insert_delivery(&next);
    timeout(SOON, more).await.unwrap().unwrap();
    settling.commit().await.unwrap();
    change.commit().await.unwrap();
    assert!(db.claim(&TERMS).await.unwrap().is_some());
}

/// Names and ids of provisioned accounts are compared exactly, and sign-ins do not rename them.
#[tokio::test]
async fn provisioned_accounts() {
    let (db, _own) = prepared().await;
    let sign_in = async |external_id: &str, name: &str| {
        let identity = NewIdentity {
            provider: "oidc",
            external_id,
            username: name,
            display_name: name,
            groups: &[],
        };
        db.save_identity(&identity).await.unwrap()
    };
    let attributes = json!({"userName": "Eva", "name": {"givenName": "Eva \u{1f600}"}});
    // Provisioned with the same id as the account, except for one.
    let account = |person, external_id, key| UserToProvision {
        id: person,
        person,
        external_id,
        user_name: "Eva",
        key,
        display_name: "Eva N.",
        disabled: false,
        attributes: &attributes,
    };
    let eva = Uuid::new_v4();
    let known = |person, provisioned| Some(KnownIdentity { person, disabled: false, provisioned });
    let mut tx = db.begin().await.unwrap();
    assert_eq!(tx.identity("e1").await.unwrap(), None);
    tx.insert_identity(&account(eva, "e1", "eva")).await.unwrap();
    assert_eq!(tx.identity("e1").await.unwrap(), known(eva, None));
    assert!(matches!(tx.provisioned_user(eva).await, Err(Error::NotFound)));
    tx.insert_provisioned(&account(eva, "e1", "eva")).await.unwrap();
    assert_eq!(tx.identity("e1").await.unwrap(), known(eva, Some(eva)));
    assert_eq!(tx.identity("e1 ").await.unwrap(), None);
    tx.commit().await.unwrap();
    assert_eq!(sign_in("e1", "someone").await, (eva, false));

    // Another account, which was known by another id.
    let adam = sign_in("a0", "adam").await.0;
    db.rename_identity("oidc", "a0", "a1").await.unwrap();
    assert_eq!(sign_in("a1", "Adam").await.0, adam);
    // Not over another one.
    db.rename_identity("oidc", "a1", "e1").await.unwrap();
    db.rename_identity("ldap", "a1", "a2").await.unwrap();
    assert_eq!((sign_in("a1", "Adam").await.0, sign_in("e1", "x").await.0), (adam, eva));

    let mut tx = db.begin().await.unwrap();
    let twice = tx.insert_provisioned(&account(adam, "a1", "eva")).await;
    assert!(matches!(twice, Err(Error::Unique(_))), "{twice:?}");
    tx.rollback().await.unwrap();
    let mut tx = db.begin().await.unwrap();
    let mut second = account(adam, "a1", "adam");
    tx.insert_provisioned(&second).await.unwrap();
    tx.commit().await.unwrap();
    let mut tx = db.begin().await.unwrap();
    second.disabled = true;
    second.external_id = "a2";
    tx.update_provisioned(&second).await.unwrap();
    tx.commit().await.unwrap();

    assert_eq!(db.count_provisioned_users().await.unwrap(), 2);
    let ids = async |skip, limit| {
        let users = db.provisioned_users(skip, limit).await.unwrap();
        users.into_iter().map(|user| user.id).collect::<Vec<_>>()
    };
    assert_eq!((ids(0, 9).await, ids(1, 1).await), (vec![eva, adam], vec![adam]));
    let first = db.provisioned_users_after(Uuid::nil(), 1).await.unwrap()[0].id;
    let second = db.provisioned_users_after(first, 9).await.unwrap();
    assert!(second.len() == 1 && second[0].id != first);
    assert!(db.provisioned_users_after(second[0].id, 9).await.unwrap().is_empty());
    let find = async |key: UserKey<'_>| db.find_provisioned_user(key).await.unwrap();
    let found = find(UserKey::Id(eva)).await.unwrap();
    assert_eq!((found.external_id.as_str(), &found.attributes), ("e1", &attributes));
    let found = find(UserKey::ExternalId("a2")).await.unwrap();
    assert!(found.id == adam && found.disabled && found.updated_at != found.created_at);
    assert_eq!(find(UserKey::Name("eva")).await.unwrap().id, eva);
    for nobody in ["Eva", "ev\u{e1}", "a1", ""] {
        assert!(find(UserKey::Name(nobody)).await.is_none(), "{nobody}");
        assert!(find(UserKey::ExternalId(nobody)).await.is_none(), "{nobody}");
    }
    let names: Vec<_> = db.users().await.unwrap().into_iter().map(|user| user.username).collect();
    assert_eq!(names, ["Eva", "Eva"], "not renamed at sign-in");

    // A session starts only for the person who was confirmed.
    for (n, external_id, starts) in [(1, "e1", true), (2, "e2", false), (3, "E1", false)] {
        let mut tx = db.begin().await.unwrap();
        let external_id = Some(external_id);
        let session =
            NewSession { hash: &[n], person: eva, password_hash: None, external_id, hours: 1 };
        assert_eq!(tx.start_session(&session).await.unwrap(), starts);
        tx.commit().await.unwrap();
    }

    // It moves to another account, and the old one is nobody's.
    let other = sign_in("e3", "eva").await.0;
    let mut tx = db.begin().await.unwrap();
    tx.retire_identity(eva, "retired", other).await.unwrap();
    let moved = UserToProvision { person: other, ..account(eva, "e3", "eva") };
    tx.update_provisioned(&moved).await.unwrap();
    tx.commit().await.unwrap();
    let found = find(UserKey::ExternalId("e3")).await.unwrap();
    assert_eq!((found.id, found.person), (eva, other));
    assert_eq!(sign_in("retired", "x").await, (eva, true));
    let mut tx = db.begin().await.unwrap();
    tx.delete_provisioned(eva).await.unwrap();
    tx.commit().await.unwrap();
    assert!(find(UserKey::Id(eva)).await.is_none());
    assert_eq!(sign_in("e3", "someone").await, (other, false), "the account is still there");
}

/// More members than one statement changes, and names with every kind of character.
#[tokio::test]
async fn provisioned_groups() {
    let (db, _own) = prepared().await;
    let attributes = json!({});
    let mut tx = db.begin().await.unwrap();
    let mut people = vec![];
    for n in 0..1100 {
        let (id, name) = (Uuid::new_v4(), format!("u{n}"));
        let user = UserToProvision {
            id,
            person: Uuid::new_v4(),
            external_id: &name,
            user_name: &name,
            key: &name,
            display_name: &name,
            disabled: false,
            attributes: &attributes,
        };
        tx.insert_identity(&user).await.unwrap();
        tx.insert_provisioned(&user).await.unwrap();
        people.push(id);
    }
    let odd = "a \"\\/\n\u{1f600} \u{e1}";
    let group = |name, external_id| GroupToProvision {
        id: Uuid::new_v4(),
        display_name: name,
        key: name,
        external_id,
        external_key: external_id,
    };
    let (all, few) = (group(odd, Some("Id")), group("few", None));
    let last = people.len() - 1;
    for (group, members) in [(&all, &people[..last]), (&few, &people[..2])] {
        tx.insert_group(group).await.unwrap();
        tx.add_members(group.id, members).await.unwrap();
        tx.apply_groups(&people).await.unwrap();
        assert_eq!(tx.members_of(group.id).await.unwrap().len(), members.len());
    }
    let nobody = Uuid::new_v4();
    let known = tx.known_users(&[people[0], nobody]).await.unwrap();
    assert_eq!((known.len(), known[0].id, known[0].name.as_str()), (1, people[0], "u0"));
    assert!(matches!(tx.provisioned_group(nobody).await, Err(Error::NotFound)));
    tx.commit().await.unwrap();

    let groups_of = async |n: usize| {
        let name = format!("u{n}");
        let user = db.users().await.unwrap().into_iter().find(|user| user.username == name);
        std::collections::BTreeSet::from_iter(user.unwrap().groups)
    };
    let set = |names: &[&str]| names.iter().map(|name| name.to_string()).collect();
    assert_eq!(groups_of(0).await, set(&[odd, "Id", "few"]));
    assert_eq!(groups_of(last - 1).await, set(&[odd, "Id"]));
    let sign_in = async |n: usize| {
        let name = format!("u{n}");
        let identity = NewIdentity {
            provider: "oidc",
            external_id: &name,
            username: &name,
            display_name: &name,
            groups: &["token".to_owned()],
        };
        db.save_identity(&identity).await.unwrap();
        groups_of(n).await
    };
    assert_eq!(sign_in(0).await, set(&[odd, "Id", "few"]));
    assert_eq!(sign_in(last).await, set(&["token"]), "never in a group");

    assert_eq!(db.count_provisioned_groups().await.unwrap(), 2);
    let list = db.provisioned_groups(0, 9).await.unwrap();
    let counts: Vec<_> = list.iter().map(|group| (group.id, group.members)).collect();
    // Those of one transaction have the same time in PostgreSQL.
    assert_eq!(counts.len(), 2);
    assert!(counts.contains(&(all.id, last as i64)) && counts.contains(&(few.id, 2)));
    assert_eq!(db.provisioned_groups(1, 9).await.unwrap()[0].id, list[1].id);
    let first = db.provisioned_groups_after(Uuid::nil(), 1).await.unwrap()[0].id;
    let second = db.provisioned_groups_after(first, 9).await.unwrap();
    assert!(second.len() == 1 && second[0].id != first);
    let find = async |key: GroupKey<'_>| db.find_provisioned_group(key).await.unwrap();
    let found = find(GroupKey::Name(odd)).await.unwrap();
    assert_eq!((found.id, found.display_name.as_str()), (all.id, odd));
    assert_eq!(found.external_id.as_deref(), Some("Id"));
    assert_eq!(find(GroupKey::Id(few.id)).await.unwrap().external_id, None);
    assert_eq!(find(GroupKey::ExternalId("Id")).await.unwrap().id, all.id);
    assert!(find(GroupKey::ExternalId("id")).await.is_none());
    assert_eq!(db.provisioned_groups_of(people[0]).await.unwrap().len(), 2);
    let members = db.provisioned_members(few.id).await.unwrap();
    let names: Vec<_> = members.iter().map(|member| member.name.as_str()).collect();
    assert!(members.len() == 2 && names.contains(&"u0") && names.contains(&"u1"));

    let mut tx = db.begin().await.unwrap();
    assert!(tx.is_named(&["x", "Id"], few.id).await.unwrap());
    assert!(tx.is_named(&[odd], few.id).await.unwrap());
    assert!(!tx.is_named(&[odd, "Id"], all.id).await.unwrap());
    assert_eq!(tx.named_members(few.id).await.unwrap().len(), 2);
    for wrong in [group("few", None), group("new", Some("Id"))] {
        tx.savepoint().await.unwrap();
        assert!(matches!(tx.insert_group(&wrong).await, Err(Error::Unique(_))));
        tx.undo().await.unwrap();
    }
    // Without an id, there can be several.
    tx.insert_group(&group("new", None)).await.unwrap();
    tx.remove_members(all.id, &people[1..last]).await.unwrap();
    tx.delete_provisioned(people[0]).await.unwrap();
    assert!(tx.members_of(all.id).await.unwrap().is_empty());
    let renamed = GroupToProvision { key: "renamed", external_id: None, external_key: None, ..few };
    tx.update_group(&renamed).await.unwrap();
    tx.apply_groups(&people).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!((groups_of(1).await, groups_of(2).await), (set(&["renamed"]), set(&[])));
    let mut tx = db.begin().await.unwrap();
    tx.delete_group(few.id).await.unwrap();
    tx.apply_groups(&people[..2]).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!((groups_of(0).await, groups_of(1).await), (set(&[]), set(&[])));
    assert_eq!(groups_of(last).await, set(&["token"]));
}

/// Whoever signs in while their account is provisioned does not get the old name back.
#[tokio::test]
async fn a_sign_in_waits_for_the_identity_provider() {
    let (db, _own) = prepared().await;
    let attributes = json!({"userName": "Eva"});
    let user = UserToProvision {
        id: Uuid::new_v4(),
        person: Uuid::new_v4(),
        external_id: "e1",
        user_name: "Eva",
        key: "eva",
        display_name: "Eva",
        disabled: false,
        attributes: &attributes,
    };
    let identity = NewIdentity {
        provider: "oidc",
        external_id: "e1",
        username: "token",
        display_name: "token",
        groups: &[],
    };
    let former = NewIdentity { external_id: "e0", ..identity };
    let old = db.save_identity(&former).await.unwrap().0;
    let mut tx = db.begin().await.unwrap();
    tx.insert_identity(&user).await.unwrap();
    tx.insert_provisioned(&user).await.unwrap();
    // The second one may wait, or find the account that is there already.
    let renamed = db.rename_identity("oidc", "e0", "e1");
    let mut both = futures::future::join(db.save_identity(&identity), renamed);
    assert!(timeout(WHILE, &mut both).await.is_err());
    tx.commit().await.unwrap();
    let (saved, renamed) = timeout(SOON, both).await.unwrap();
    assert_eq!(saved.unwrap(), (user.person, false));
    renamed.unwrap();
    let users = db.users().await.unwrap();
    let name = |id| &users.iter().find(|account| account.id == id).unwrap().username;
    assert_eq!((name(user.person).as_str(), name(old).as_str()), ("Eva", "token"));

    // Nobody changes the account at a sign-in while the provider does.
    let mut tx = db.begin().await.unwrap();
    tx.provisioned_user(user.id).await.unwrap();
    let mut rename = db.rename_identity("oidc", "e1", "e2");
    assert!(timeout(WHILE, &mut rename).await.is_err());
    tx.rollback().await.unwrap();
    timeout(SOON, rename).await.unwrap().unwrap();
    db.rename_identity("oidc", "e2", "e1").await.unwrap();

    // Not even when the provider changes the id that the sign-in looks for.
    let changed = UserToProvision { external_id: "e3", ..user };
    for rename in [false, true] {
        let mut tx = db.begin().await.unwrap();
        tx.provisioned_user(user.id).await.unwrap();
        let mut arrive = std::pin::pin!(async {
            match rename {
                true => db.rename_identity("oidc", "e1", "e2").await.map(|()| None),
                false => db.save_identity(&identity).await.map(Some),
            }
        });
        assert!(timeout(WHILE, &mut arrive).await.is_err());
        // With the sign-in still under way.
        let change = async {
            tx.update_provisioned(&changed).await?;
            tx.commit().await
        };
        let (change, arrived) = futures::join!(change, timeout(SOON, arrive));
        change.unwrap();
        let mut tx = db.begin().await.unwrap();
        if let Some((other, _)) = arrived.unwrap().unwrap() {
            assert_ne!(other, user.person, "it is not theirs any more");
            tx.retire_identity(other, "nobody", user.person).await.unwrap();
        }
        let known = tx.identity("e3").await.unwrap().unwrap();
        assert!(known.person == user.person && known.provisioned == Some(user.id));
        tx.update_provisioned(&user).await.unwrap();
        tx.commit().await.unwrap();
    }

    // Whoever is taken out of a group at the same moment does not get it back.
    let token = ["token".to_owned()];
    let identity = NewIdentity { groups: &token, ..identity };
    let group = GroupToProvision {
        id: Uuid::new_v4(),
        display_name: "g",
        key: "g",
        external_id: None,
        external_key: None,
    };
    let mut tx = db.begin().await.unwrap();
    tx.insert_group(&group).await.unwrap();
    tx.add_members(group.id, &[user.id]).await.unwrap();
    tx.apply_groups(&[user.id]).await.unwrap();
    let mut arrive = db.save_identity(&identity);
    assert!(timeout(WHILE, &mut arrive).await.is_err());
    tx.remove_members(group.id, &[user.id]).await.unwrap();
    tx.apply_groups(&[user.id]).await.unwrap();
    tx.commit().await.unwrap();
    timeout(SOON, arrive).await.unwrap().unwrap();
    let users = db.users().await.unwrap();
    let account = users.iter().find(|account| account.id == user.person).unwrap();
    assert!(account.groups.is_empty(), "{:?}", account.groups);

    // Both at once, many times: neither gives up.
    let change = async {
        for _ in 0..30 {
            let mut tx = db.begin().await?;
            tx.provisioned_user(user.id).await?;
            tx.update_provisioned(&user).await?;
            tx.end_sessions_of(user.person).await?;
            tx.commit().await?;
        }
        Ok::<_, Error>(())
    };
    let arrive = async {
        for n in 0..30 {
            db.save_identity(&identity).await?;
            let mut tx = db.begin().await?;
            let session = NewSession {
                hash: &[n],
                person: user.person,
                password_hash: None,
                external_id: Some("e1"),
                hours: 1,
            };
            assert!(tx.start_session(&session).await?);
            tx.commit().await?;
        }
        Ok::<_, Error>(())
    };
    let (changed, arrived) = futures::join!(change, arrive);
    changed.unwrap();
    arrived.unwrap();
}

/// Two replicas do not apply the same change, and a change that was done is not done again.
#[tokio::test]
async fn replicas_take_different_schedules() {
    let (db, _own) = prepared().await;
    let (first, second, later) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let mut tx = db.begin().await.unwrap();
    for (id, seconds) in [(first, 0), (second, 0), (later, 3600)] {
        let schedule = NewSchedule {
            id,
            project: "a",
            title: "x",
            changes: &[],
            due_in_seconds: seconds,
            series: Some(first),
            approved: false,
            author_id: "x",
            person: None,
            author: "x",
        };
        tx.insert_schedule(&schedule).await.unwrap();
    }
    tx.commit().await.unwrap();

    let mut one = db.begin().await.unwrap();
    assert_eq!(one.next_due(false).await.unwrap().unwrap().project, "a");
    let taken = one.next_due(false).await.unwrap().unwrap().id;
    let other = if taken == first { second } else { first };
    assert_eq!(one.due_schedule("a", taken).await.unwrap().unwrap().id, taken);
    let mut two = db.begin().await.unwrap();
    // Not the one that the other replica has, and not the one that is not due.
    assert!(two.due_schedule("a", taken).await.unwrap().is_none());
    assert!(two.due_schedule("a", later).await.unwrap().is_none());
    assert_eq!(two.due_schedule("a", other).await.unwrap().unwrap().id, other);
    two.rollback().await.unwrap();

    assert!(one.settle_schedule(taken, "applied", None).await.unwrap());
    // Only what waits is settled.
    assert!(!one.settle_schedule(taken, "failed", Some("x")).await.unwrap());
    assert_eq!(one.stop_series(first, taken, "stopped").await.unwrap(), 2);
    one.commit().await.unwrap();
    let mut tx = db.begin().await.unwrap();
    assert!(tx.next_due(false).await.unwrap().is_none());
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn old_entries_of_the_operators_log_are_removed() {
    let (db, direct, _own) = database::create().await;
    // Old and new, the two actions and another one, the operator and another organization.
    for (at, action, organization) in [
        ("2020-01-01 00:00:00", "organization.create", "default"),
        ("2020-01-01 00:00:00", "organization.delete", "default"),
        ("2020-01-01 00:00:00", "flag.update", "default"),
        ("2020-01-01 00:00:00", "organization.create", "other"),
        ("2099-01-01 00:00:00", "organization.create", "default"),
    ] {
        let statement = format!(
            "insert into audit (at, actor, action, target, organization)
             values ('{at}', 'x', '{action}', 'x', '{organization}')"
        );
        assert_eq!(direct.run(&statement).await, Ok(1));
    }
    assert_eq!(db.remove(Outdated::OperatorLog).await.unwrap(), 2);
    assert_eq!(db.remove(Outdated::OperatorLog).await.unwrap(), 0);
    assert_eq!(direct.number("select count(*) from audit").await, 3);
    // Nothing else can be removed, also not right after.
    assert!(direct.run("delete from audit").await.is_err());
}

/// Data warehouses get an exposure again when its unit has seen a second variant.
#[tokio::test]
async fn an_exposure_is_exported_again_when_it_becomes_multiple() {
    let (db, direct, _own) = database::create().await;
    let mut tx = db.begin().await.unwrap();
    let environment =
        NewEnvironment { key: "production", name: "p", protected: false, position: 0 };
    tx.insert_environment(&environment).await.unwrap();
    tx.insert_project(&project("a")).await.unwrap();
    tx.commit().await.unwrap();
    let experiment = experiment(&*db, "a").await;
    let day = 86_400_000;
    // 2 January 1970, and a later day than the first one that is sent.
    let report = async |unit: &str, variant: &str| {
        let exposure = NewExposure {
            experiment,
            unit: unit.into(),
            variant: variant.into(),
            multiple: false,
            first_at: day,
        };
        let mut report = db.report().await.unwrap();
        report.add_exposures(&[exposure]).await.unwrap();
        report.commit().await.unwrap();
    };
    report("same", "on").await;
    report("changed", "on").await;
    let units = async |since: &str, on: &str| {
        let rows = db.exported_exposures(OPERATOR, since, on, 0, 10).await.unwrap();
        rows.into_iter().map(|r| (r.unit, r.multiple)).collect::<Vec<_>>()
    };
    assert_eq!(units("1970-01-01", "1970-01-02").await.len(), 2);
    let today = biatec_control_plane::billing::day(biatec_control_plane::billing::today(
        &biatec_proto::clock::SystemClock,
    ));
    assert_eq!(units("1970-01-01", &today).await, []);

    report("same", "on").await;
    report("changed", "off").await;
    assert_eq!(units("1970-01-01", &today).await, [("changed".to_owned(), true)]);
    // Not to a warehouse that never got that day.
    assert_eq!(units("1970-01-03", &today).await, []);
    // Those without the time, such as from before an upgrade, get it before the next send.
    assert!(direct.run("update exposures set multiple_since = null").await.is_ok());
    assert_eq!(units("1970-01-01", &today).await, []);
    db.mark_multiple(OPERATOR).await.unwrap();
    assert_eq!(units("1970-01-01", &today).await, [("changed".to_owned(), true)]);

    // A later report does not move the day.
    let columns = [("exposures", "1 = 1".to_owned())];
    let before = direct.dump(&columns).await;
    report("changed", "on").await;
    assert_eq!(direct.dump(&columns).await, before);
}

async fn follow(db: &dyn Database, project: &str, environment: &str, url: &str) {
    let mut tx = db.begin().await.unwrap();
    let source = GitSourceSettings {
        id: Uuid::new_v4(),
        project,
        environment,
        url,
        // Kept exactly, spaces and letters of all scripts.
        token: "t ",
        author_id: "user:x",
        author: "Zoë ",
    };
    tx.save_git_source(&source).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn a_flag_file_is_read_by_one_at_a_time_and_goes_with_what_it_belongs_to() {
    let (db, _own) = prepared().await;
    follow(&*db, "a", "development", "https://example.com/a.json").await;
    let listed = db.git_sources("a").await.unwrap();
    let source = &listed[0];
    assert_eq!((&*source.token, &*source.author, &*source.organization), ("t ", "Zoë ", OPERATOR));
    assert_eq!((&*source.content_hash, &*source.managed, &*source.flag_problems), ("", "[]", "[]"));
    let id = source.id;

    assert_eq!(db.due_git_sources(100, 10).await.unwrap().len(), 1);
    assert!(db.claim_git_source(id, "one", 100, 200).await.unwrap());
    assert!(!db.claim_git_source(id, "two", 150, 250).await.unwrap());
    assert!(db.due_git_sources(150, 10).await.unwrap().is_empty());
    // Only the holder says how it went.
    db.settle_git_source(id, "two", "timeout", 150, 160).await.unwrap();
    db.settle_git_source(id, "one", "status_404", 151, 161).await.unwrap();
    let source = db.git_sources("a").await.unwrap().remove(0);
    assert_eq!((&*source.problem, source.checked_at, source.applied_at), ("status_404", 151, 0));
    assert!(db.due_git_sources(160, 10).await.unwrap().is_empty());

    assert!(db.claim_git_source(id, "one", 161, 300).await.unwrap());
    let mut tx = db.begin().await.unwrap();
    assert!(!tx.hold_git_source(id, "two").await.unwrap());
    assert!(tx.hold_git_source(id, "one").await.unwrap());
    let applied = GitSourceApplied {
        content_hash: "abc",
        managed: r#"["f"]"#,
        flag_problems: "[]",
        now: 170,
        next: 230,
    };
    tx.applied_git_source(id, "one", &applied).await.unwrap();
    tx.commit().await.unwrap();
    let source = db.git_sources("a").await.unwrap().remove(0);
    assert_eq!((&*source.content_hash, &*source.problem, source.applied_at), ("abc", "", 170));
    assert!(db.due_git_sources(229, 10).await.unwrap().is_empty());

    // A change of the settings takes the right away, forgets what was applied, but not which
    // flags there are.
    assert!(db.claim_git_source(id, "one", 230, 400).await.unwrap());
    follow(&*db, "a", "development", "https://example.com/b.json").await;
    let mut tx = db.begin().await.unwrap();
    assert!(!tx.hold_git_source(id, "one").await.unwrap());
    let source = tx.git_source("a", "development").await.unwrap().unwrap();
    assert_eq!((source.id, &*source.content_hash, &*source.managed), (id, "", r#"["f"]"#));
    assert!(tx.claim_git_source_anew("a", "development", "two", 500).await.unwrap());
    assert!(tx.hold_git_source(id, "two").await.unwrap());
    assert!(!tx.claim_git_source_anew("a", "production", "two", 500).await.unwrap());
    assert!(!tx.delete_git_source("b", "development").await.unwrap());
    tx.commit().await.unwrap();

    // With the project, the environment and the organization.
    follow(&*db, "b", "production", "https://example.com/c.json").await;
    let mut tx = db.begin().await.unwrap();
    tx.delete_environment("development").await.unwrap();
    tx.commit().await.unwrap();
    assert!(db.git_sources("a").await.unwrap().is_empty());
    assert_eq!(db.git_sources("b").await.unwrap().len(), 1);
    let mut tx = db.begin().await.unwrap();
    tx.delete_project("b").await.unwrap();
    tx.commit().await.unwrap();
    assert!(db.due_git_sources(i64::MAX, 10).await.unwrap().is_empty());

    let person = Uuid::new_v4();
    let mut tx = db.begin().await.unwrap();
    let user = NewUser { id: person, username: "acme", display_name: "", password_hash: "x" };
    tx.insert_user(&user).await.unwrap();
    tx.insert_organization("acme", "Acme", false, person).await.unwrap();
    let project = NewProject { organization: "acme", ..project("acme.web") };
    tx.insert_project(&project).await.unwrap();
    tx.commit().await.unwrap();
    follow(&*db, "acme.web", "production", "https://example.com/d.json").await;
    let due = db.due_git_sources(0, 10).await.unwrap();
    assert_eq!(due.iter().map(|s| &*s.organization).collect::<Vec<_>>(), ["acme"]);
    let mut tx = db.begin().await.unwrap();
    assert!(tx.set_blocked("acme", true).await.unwrap());
    tx.commit().await.unwrap();
    assert!(db.due_git_sources(0, 10).await.unwrap().is_empty());
    let mut tx = db.begin().await.unwrap();
    tx.delete_organization("acme").await.unwrap();
    tx.commit().await.unwrap();
    assert!(db.git_sources("acme.web").await.unwrap().is_empty());
}

/// A warehouse that failed waits, until its settings are found to work.
#[tokio::test]
async fn a_warehouse_is_resumed_only_while_nobody_sends() {
    let (db, _direct, _own) = database::create().await;
    let id = Uuid::new_v4();
    let warehouse = WarehouseSettings {
        id,
        organization: OPERATOR,
        kind: "clickhouse",
        settings: "{}",
        secret: "",
        first_day: "2027-01-01",
    };
    let mut tx = db.begin().await.unwrap();
    tx.save_warehouse(&warehouse).await.unwrap();
    tx.commit().await.unwrap();
    assert!(db.claim_warehouse(id, "one", 100, 200).await.unwrap());
    db.resume_warehouse(id).await.unwrap();
    assert!(!db.claim_warehouse(id, "two", 110, 210).await.unwrap());
    db.settle_warehouse(id, "one", "", "rows", 10_000).await.unwrap();
    assert!(!db.claim_warehouse(id, "two", 300, 400).await.unwrap());
    db.resume_warehouse(id).await.unwrap();
    assert_eq!(db.warehouses().await.unwrap()[0].problem, "");
    assert!(db.claim_warehouse(id, "two", 300, 400).await.unwrap());
}
