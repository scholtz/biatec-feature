//! What only installations with SQL Server need.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use biatec_control_plane::auth::OPERATOR;
use biatec_control_plane::db::{self, Error, ExperimentPlan, NewMetric, NewProject};
use biatec_control_plane::model::MetricKind;
use database::Engine;
use reqwest::Url;
use tokio::io::copy_bidirectional;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio::time::timeout;
use uuid::Uuid;

mod database;

fn project(key: &str) -> NewProject<'_> {
    NewProject { key, name: key, description: "", organization: OPERATOR }
}

/// The driver can connect again by itself, and the server can end a transaction because of
/// an error. The rest of the work must not be stored alone.
#[tokio::test]
async fn half_a_transaction_is_never_stored() {
    if database::engine() != Engine::SqlServer {
        return;
    }
    let (db, direct, _own) = database::create().await;
    let mut tx = db.begin().await.unwrap();
    tx.insert_project(&project("first")).await.unwrap();
    let sessions = "select cast(s.session_id as nvarchar(10)) from sys.dm_exec_sessions s
         where s.database_id = db_id() and s.open_transaction_count > 0
             and s.is_user_process = 1";
    let sessions = direct.texts(sessions).await;
    assert_eq!(sessions.len(), 1);
    direct.run(&format!("kill {}", sessions[0])).await.unwrap();
    let after = tx.insert_project(&project("second")).await;
    assert!(matches!(after, Err(Error::Unavailable(_))), "{after:?}");
    assert!(tx.insert_project(&project("second")).await.is_err());
    assert!(tx.undo().await.is_err());
    assert!(tx.commit().await.is_err());

    direct.run("insert into environments ([key], name) values ('production', '')").await.unwrap();
    let mut report = db.report().await.unwrap();
    assert!(report.is_new(Uuid::new_v4()).await.unwrap());
    let (project, name, unit) = ("a".into(), "buy".into(), "u".into());
    let unusable = NewMetric { project, name, unit, value: 1.0, at: i64::MAX, fields: None };
    let error = report.add_metrics("production", &[unusable]).await;
    assert!(matches!(error, Err(Error::Data(_))), "{error:?}");
    assert!(report.is_new(Uuid::new_v4()).await.is_err());
    assert!(report.commit().await.is_err());
    assert!(db.project_keys().await.unwrap().is_empty());
    assert_eq!(direct.number("select count(*) from event_batches").await, 0);
}

/// As when the server moves to another machine.
#[tokio::test]
async fn a_statement_that_the_server_ends_can_be_repeated() {
    if database::engine() != Engine::SqlServer {
        return;
    }
    let (db, direct, _own) = database::create().await;
    let mut holder = db.begin().await.unwrap();
    holder.insert_project(&project("a")).await.unwrap();
    let mut waiting = db.begin().await.unwrap();
    let new = project("a");
    let kill = async {
        let blocked = "select cast(r.session_id as nvarchar(10)) from sys.dm_exec_requests r
             join sys.dm_exec_sessions s on s.session_id = r.session_id
             where r.database_id = db_id() and r.blocking_session_id <> 0
                 and s.is_user_process = 1";
        let mut sessions = vec![];
        while sessions.is_empty() {
            sessions = direct.texts(blocked).await;
        }
        direct.run(&format!("kill {}", sessions[0])).await.unwrap();
    };
    let (ended, ()) = tokio::join!(waiting.insert_project(&new), kill);
    assert!(matches!(ended, Err(Error::Unavailable(_))), "{ended:?}");
}

/// Passes everything on, until nothing more comes through the connections of that time.
async fn proxy(server: String) -> (SocketAddr, Arc<Notify>) {
    let silence = Arc::new(Notify::new());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let silent = silence.clone();
    tokio::spawn(async move {
        loop {
            let (mut client, _) = listener.accept().await.unwrap();
            let (server, silent) = (server.clone(), silent.clone());
            tokio::spawn(async move {
                let mut server = TcpStream::connect(server).await.unwrap();
                tokio::select! {
                    _ = copy_bidirectional(&mut client, &mut server) => {}
                    () = silent.notified() => std::future::pending().await,
                }
            });
        }
    });
    (address, silence)
}

/// As when a machine loses its power.
#[tokio::test]
async fn a_server_without_answers_does_not_keep_the_connections() {
    if database::engine() != Engine::SqlServer {
        return;
    }
    let (_db, url, _own) = database::create_with_url().await;
    let mut url = Url::parse(&url).unwrap();
    let server = format!("{}:{}", url.host_str().unwrap(), url.port().unwrap_or(1433));
    let (address, silence) = proxy(server).await;
    url.set_host(Some("127.0.0.1")).unwrap();
    url.set_port(Some(address.port())).unwrap();
    let db = db::connect(url.as_str(), 2).await.unwrap();
    let open = [db.begin().await.unwrap(), db.begin().await.unwrap()];
    silence.notify_waiters();
    drop(open);
    let works = async { while db.project_keys().await.is_err() {} };
    timeout(Duration::from_secs(15), works).await.unwrap();
}

#[tokio::test]
async fn readers_that_would_wait_for_writers_are_refused() {
    if database::engine() != Engine::SqlServer {
        return;
    }
    let (db, direct, _own) = database::create().await;
    let option = "declare @name sysname = db_name();
         exec('alter database [' + @name + '] set read_committed_snapshot off
             with rollback immediate')";
    direct.run(option).await.unwrap();
    let error = db.migrate().await.unwrap_err().to_string();
    assert!(error.contains("read_committed_snapshot on"), "{error}");
}

/// The server has to stop too, not only the client.
#[tokio::test]
async fn a_long_statement_ends_on_the_server() {
    if database::engine() != Engine::SqlServer {
        return;
    }
    let (db, direct, _own) = database::create().await;
    let experiment = Uuid::from_u128(1);
    // Far more events than anybody can count in time.
    for statement in [
        &format!(
            "insert into exposures (experiment, unit, variant, first_at)
             values ('{experiment}', 0x61, 0x61, '2020-01-01')"
        ),
        "exec sp_rename 'metric_events', 'one_event'",
        "create view metric_events as
             select 'p' as project, 'e' as environment, 0x61 as name, 0x61 as unit,
                 cast(a.object_id as float) as value, cast('2021-01-01' as datetime2) as at
             from sys.all_columns a cross join sys.all_columns b cross join sys.all_columns c",
    ] {
        direct.run(statement).await.unwrap();
    }
    let mut tx = db.begin().await.unwrap();
    tx.limit_time(Duration::from_millis(900)).await.unwrap();
    let plan = ExperimentPlan {
        id: experiment,
        environment: "e".into(),
        control_variant: "a".into(),
        metrics: vec![],
        allocation: BTreeMap::new(),
    };
    let started = Instant::now();
    let late = tx.totals("p", &plan, "a", MetricKind::Mean, 1e12, 14).await;
    assert!(matches!(late, Err(Error::Unavailable(_))), "{late:?}");
    assert!(started.elapsed() < Duration::from_secs(5));
    // Not the work that the server itself does in the database.
    let running = "select count(*) from sys.dm_exec_requests r
         join sys.dm_exec_sessions s on s.session_id = r.session_id
         where r.database_id = db_id() and r.session_id <> @@spid and s.is_user_process = 1";
    let ended = async { while direct.number(running).await > 0 {} };
    timeout(Duration::from_secs(5), ended).await.unwrap();
}
