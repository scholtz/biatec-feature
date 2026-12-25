use std::sync::Arc;

use async_trait::async_trait;
use sqlx::{AssertSqlSafe, Connection, Executor, PgConnection, PgPool};

use super::{Blocked, Direct};

pub struct Server(pub String);

impl Server {
    async fn run(&self, statement: String) {
        let mut connection = PgConnection::connect(&self.0).await.unwrap();
        connection.execute(AssertSqlSafe(statement)).await.unwrap();
    }
}

#[async_trait]
impl super::Server for Server {
    async fn create(&self, name: &str) {
        self.run(format!("create database {name}")).await;
    }

    async fn delete(&self, name: &str) {
        self.run(format!("drop database {name} with (force)")).await;
    }

    fn direct(&self, url: &str) -> Arc<dyn Direct> {
        Arc::new(Postgres(PgPool::connect_lazy(url).unwrap()))
    }
}

pub struct Postgres(pub PgPool);

#[async_trait]
impl Direct for Postgres {
    async fn run(&self, statement: &str) -> Result<u64, String> {
        let result = sqlx::query(AssertSqlSafe(statement)).execute(&self.0).await;
        result.map(|changed| changed.rows_affected()).map_err(|error| error.to_string())
    }

    async fn number(&self, query: &str) -> i64 {
        let query = AssertSqlSafe(format!("select ({query})::bigint"));
        sqlx::query_scalar(query).fetch_one(&self.0).await.unwrap()
    }

    async fn texts(&self, query: &str) -> Vec<String> {
        sqlx::query_scalar(AssertSqlSafe(query)).fetch_all(&self.0).await.unwrap()
    }

    async fn dump(&self, tables: &[(&str, String)]) -> String {
        let mut dump = String::new();
        for (table, condition) in tables {
            let query = format!(
                "select coalesce(jsonb_agg(to_jsonb(t) order by to_jsonb(t)), '[]')::text
                 from {table} t where {condition}"
            );
            let rows: String =
                sqlx::query_scalar(AssertSqlSafe(query)).fetch_one(&self.0).await.unwrap();
            dump.push_str(&rows);
        }
        dump
    }

    async fn block_events(&self) -> Box<dyn Blocked> {
        let mut lock = self.0.begin().await.unwrap();
        sqlx::query("lock table metric_events").execute(&mut *lock).await.unwrap();
        Box::new(Lock(lock))
    }
}

struct Lock(sqlx::Transaction<'static, sqlx::Postgres>);

#[async_trait]
impl Blocked for Lock {
    async fn free(self: Box<Self>) {
        self.0.rollback().await.unwrap();
    }
}
