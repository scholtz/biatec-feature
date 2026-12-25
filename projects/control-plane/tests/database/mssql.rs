use std::sync::Arc;

use async_trait::async_trait;
use mssql_rs::{AuthMethod, Client, Config, Row};
use reqwest::Url;

use super::{Blocked, Direct};

pub struct Server(pub String);

async fn connect(url: &str) -> Client {
    let url = Url::parse(url).unwrap();
    let mut config = Config::new();
    config
        .host(url.host_str().unwrap())
        .port(url.port().unwrap_or(1433))
        .database(url.path().trim_start_matches('/'))
        .authentication(AuthMethod::sql_server(url.username(), url.password().unwrap()))
        .trust_cert();
    Client::connect(&config).await.unwrap()
}

impl Server {
    async fn run(&self, statement: String) {
        connect(&self.0).await.simple_query(statement).await.unwrap();
    }
}

#[async_trait]
impl super::Server for Server {
    async fn create(&self, name: &str) {
        // Nothing may depend on the default of the server.
        self.run(format!("create database {name} collate SQL_Latin1_General_CP1_CI_AS")).await;
        self.run(format!("alter database {name} set read_committed_snapshot on")).await;
    }

    async fn delete(&self, name: &str) {
        // It would wait for connections that the test has left open.
        self.run(format!("alter database {name} set single_user with rollback immediate")).await;
        self.run(format!("drop database {name}")).await;
    }

    fn direct(&self, url: &str) -> Arc<dyn Direct> {
        Arc::new(SqlServer(url.to_owned()))
    }
}

/// Every statement has a connection of its own.
struct SqlServer(String);

impl SqlServer {
    async fn rows(&self, query: String) -> Vec<Row> {
        connect(&self.0).await.simple_query(query).await.unwrap().into_first_result()
    }
}

#[async_trait]
impl Direct for SqlServer {
    async fn run(&self, statement: &str) -> Result<u64, String> {
        let result = connect(&self.0).await.execute(statement, &[]).await;
        result.map(|changed| changed.total()).map_err(|error| error.to_string())
    }

    async fn number(&self, query: &str) -> i64 {
        let rows = self.rows(format!("select cast(({query}) as bigint)")).await;
        rows[0].get(0).unwrap()
    }

    async fn texts(&self, query: &str) -> Vec<String> {
        self.rows(query.into()).await.iter().map(|row| row.get(0).unwrap()).collect()
    }

    async fn dump(&self, tables: &[(&str, String)]) -> String {
        let mut dump = String::new();
        for (table, condition) in tables {
            let rows = self.rows(format!("select * from {table} where {condition}")).await;
            let cells = |row: &Row| {
                let cells = (0..row.len()).map(|index| row.raw_value(index));
                format!("{:?}", cells.collect::<Vec<_>>())
            };
            let mut rows: Vec<String> = rows.iter().map(cells).collect();
            rows.sort();
            dump.push_str(&format!("{rows:?}"));
        }
        dump
    }

    async fn block_events(&self) -> Box<dyn Blocked> {
        let mut client = connect(&self.0).await;
        // Other locks do not stop those who only read. A change of the table does.
        let lock = "begin transaction;
             alter table metric_events set (lock_escalation = auto)";
        client.simple_query(lock).await.unwrap();
        Box::new(Lock(client))
    }
}

struct Lock(Client);

#[async_trait]
impl Blocked for Lock {
    async fn free(mut self: Box<Self>) {
        self.0.simple_query("rollback").await.unwrap();
    }
}
