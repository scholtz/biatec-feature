//! Every test has a database of its own, on the server of `DATABASE_URL`. The engine is
//! chosen here, the tests do not know it.
#![allow(dead_code)] // Not every test file uses everything.

mod mssql;
mod mysql;
pub mod postgres;

use std::sync::Arc;

use async_trait::async_trait;
use biatec_control_plane::db::{self, Database};

const CONNECTIONS: u32 = 5;

/// What a test does behind the back of the control plane, for what the interfaces of the
/// storage do not offer on purpose. The statements have to work with every engine.
#[async_trait]
pub trait Direct: Send + Sync {
    /// The number of changed rows.
    async fn run(&self, statement: &str) -> Result<u64, String>;
    /// The one integer that a query returns.
    async fn number(&self, query: &str) -> i64;
    async fn texts(&self, query: &str) -> Vec<String>;
    /// Every row of these tables, for comparisons.
    async fn dump(&self, tables: &[(&str, String)]) -> String;
    /// Nobody can read the events of experiments until this is freed.
    async fn block_events(&self) -> Box<dyn Blocked>;
}

#[async_trait]
pub trait Blocked: Send {
    async fn free(self: Box<Self>);
}

/// The server on which the databases of the tests are.
#[async_trait]
trait Server: Send + Sync {
    async fn create(&self, name: &str);
    async fn delete(&self, name: &str);
    fn direct(&self, url: &str) -> Arc<dyn Direct>;
}

/// Deletes the database at the end of the test. One of a test that has failed stays,
/// so that one can look at it.
pub struct Own {
    server: Arc<dyn Server>,
    name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    Postgres,
    MySql,
    SqlServer,
}

/// For what only one of them has.
pub fn engine() -> Engine {
    match url().split_once("://").expect("a scheme").0 {
        "mysql" => Engine::MySql,
        "mssql" => Engine::SqlServer,
        _ => Engine::Postgres,
    }
}

fn url() -> String {
    std::env::var("DATABASE_URL").expect("DATABASE_URL")
}

pub async fn create() -> (Arc<dyn Database>, Arc<dyn Direct>, Own) {
    let (db, url, own) = create_with_url().await;
    let direct = own.server.direct(&url);
    (db, direct, own)
}

pub async fn create_with_url() -> (Arc<dyn Database>, String, Own) {
    let server_url = url();
    let server: Arc<dyn Server> = match engine() {
        Engine::Postgres => Arc::new(postgres::Server(server_url.clone())),
        Engine::MySql => Arc::new(mysql::Server(server_url.clone())),
        Engine::SqlServer => Arc::new(mssql::Server(server_url.clone())),
    };
    let name = format!("test_{}", uuid::Uuid::new_v4().simple());
    server.create(&name).await;
    let own = Own { server, name: name.clone() };
    let (address, options) = server_url.split_once('?').unwrap_or((&server_url, ""));
    let base = &address[..address.rfind('/').expect("a name of a database")];
    let url = format!("{base}/{name}?{options}");
    let db = db::connect(&url, CONNECTIONS).await.unwrap();
    db.migrate().await.unwrap();
    (db, url, own)
}

impl Drop for Own {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("the database {} is kept", self.name);
            return;
        }
        let (server, name) = (self.server.clone(), std::mem::take(&mut self.name));
        // The runtime of the test cannot wait for this here.
        let done = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
            runtime.unwrap().block_on(server.delete(&name));
        });
        done.join().unwrap();
    }
}
