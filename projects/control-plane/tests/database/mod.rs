//! Every test has a database of its own.

use biatec_control_plane::db::{self, Db};
use sqlx::{Connection, Executor, PgConnection};

const CONNECTIONS: u32 = 5;

/// Deletes the database at the end of the test. One of a test that has failed stays,
/// so that one can look at it.
pub struct Own {
    server: String,
    name: String,
}

pub async fn create() -> (Db, Own) {
    let server = std::env::var("DATABASE_URL").expect("DATABASE_URL");
    let name = format!("test_{}", uuid::Uuid::new_v4().simple());
    let own = Own { name: name.clone(), server: server.clone() };
    run(&server, format!("create database {name}")).await;
    let (address, options) = server.split_once('?').unwrap_or((&server, ""));
    let base = &address[..address.rfind('/').expect("a name of a database")];
    let db = Db::connect(&format!("{base}/{name}?{options}"), CONNECTIONS).await.unwrap();
    db::migrate(&db).await.unwrap();
    (db, own)
}

async fn run(server: &str, statement: String) {
    let mut connection = PgConnection::connect(server).await.unwrap();
    connection.execute(sqlx::AssertSqlSafe(statement)).await.unwrap();
}

impl Drop for Own {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("the database {} is kept", self.name);
            return;
        }
        let server = std::mem::take(&mut self.server);
        let statement = format!("drop database {} with (force)", self.name);
        // The runtime of the test cannot wait for this here.
        let done = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
            runtime.unwrap().block_on(run(&server, statement));
        });
        done.join().unwrap();
    }
}
