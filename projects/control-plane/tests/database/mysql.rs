use std::sync::Arc;

use async_trait::async_trait;
use sqlx::mysql::{MySqlConnection, MySqlRow};
use sqlx::{AssertSqlSafe, Connection, Executor, MySqlPool, Row};

use super::{Blocked, Direct};

pub struct Server(pub String);

impl Server {
    async fn run(&self, statement: String) {
        let mut connection = MySqlConnection::connect(&self.0).await.unwrap();
        connection.execute(AssertSqlSafe(statement)).await.unwrap();
    }
}

#[async_trait]
impl super::Server for Server {
    async fn create(&self, name: &str) {
        // Nothing may depend on the default of the server.
        self.run(format!("create database {name} character set latin1")).await;
    }

    async fn delete(&self, name: &str) {
        // It would wait for transactions that the test has left open.
        let mut connection = MySqlConnection::connect(&self.0).await.unwrap();
        let open = "select id from information_schema.processlist where db = ?";
        let open: Vec<u64> =
            sqlx::query_scalar(open).bind(name).fetch_all(&mut connection).await.unwrap();
        for id in open {
            // One that has ended meanwhile is an error.
            let _ = sqlx::query(AssertSqlSafe(format!("kill {id}"))).execute(&mut connection).await;
        }
        self.run(format!("drop database {name}")).await;
    }

    fn direct(&self, url: &str) -> Arc<dyn Direct> {
        Arc::new(MySql(MySqlPool::connect_lazy(url).unwrap()))
    }
}

struct MySql(MySqlPool);

#[async_trait]
impl Direct for MySql {
    async fn run(&self, statement: &str) -> Result<u64, String> {
        let result = sqlx::query(AssertSqlSafe(statement)).execute(&self.0).await;
        result.map(|changed| changed.rows_affected()).map_err(|error| error.to_string())
    }

    async fn number(&self, query: &str) -> i64 {
        let query = AssertSqlSafe(format!("select cast(({query}) as signed)"));
        sqlx::query_scalar(query).fetch_one(&self.0).await.unwrap()
    }

    async fn texts(&self, query: &str) -> Vec<String> {
        sqlx::query_scalar(AssertSqlSafe(query)).fetch_all(&self.0).await.unwrap()
    }

    async fn dump(&self, tables: &[(&str, String)]) -> String {
        let mut dump = String::new();
        for (table, condition) in tables {
            let query = format!("select * from {table} where {condition}");
            let rows = sqlx::query(AssertSqlSafe(query)).fetch_all(&self.0).await.unwrap();
            let mut rows: Vec<String> = rows.iter().map(cells).collect();
            rows.sort();
            dump.push_str(&format!("{rows:?}"));
        }
        dump
    }

    async fn block_events(&self) -> Box<dyn Blocked> {
        let mut connection = self.0.acquire().await.unwrap();
        let lock = "lock tables metric_events write";
        sqlx::raw_sql(lock).execute(&mut *connection).await.unwrap();
        Box::new(Lock(connection))
    }
}

/// As the server has sent them.
fn cells(row: &MySqlRow) -> String {
    let cell = |index| row.get_unchecked::<Option<Vec<u8>>, _>(index);
    format!("{:?}", (0..row.len()).map(cell).collect::<Vec<_>>())
}

struct Lock(sqlx::pool::PoolConnection<sqlx::MySql>);

#[async_trait]
impl Blocked for Lock {
    async fn free(mut self: Box<Self>) {
        sqlx::raw_sql("unlock tables").execute(&mut *self.0).await.unwrap();
    }
}
