//! The implementation for SQL Server 2022.

mod access;
mod accounts;
mod catalog;
mod connection;
mod errors;
mod experiments;
mod flags;
mod housekeeping;
mod installation;
mod keys;
mod migrations;
mod monitoring;
mod organizations;
mod people;
mod projects;
mod publishing;
mod quotas;
mod requests;
mod row;
mod snapshots;
mod statement;
mod telemetry;
mod url;

use std::time::Duration;

use async_trait::async_trait;
use serde::Serialize;

use self::connection::{Connection, Manager, Pool};
use self::statement::sql;
use super::{Database, Error, Result, Transaction, UnitOfWork};

pub struct SqlServer {
    pool: Pool,
}

/// Implements the interfaces for changes.
struct Session {
    db: Connection,
    /// Of the start of a report: the date could change at midnight in the middle of it.
    today: String,
}

impl SqlServer {
    pub async fn connect(url: &str, connections: u32) -> Result<Self> {
        let time = Some(Duration::from_secs(5));
        let pool = Pool::builder(Manager(url::parse(url)?))
            .max_size(connections as usize)
            .runtime(deadpool::Runtime::Tokio1)
            .wait_timeout(time)
            .create_timeout(time)
            .recycle_timeout(time)
            .build()
            .map_err(|error| Error::Other(error.to_string()))?;
        let server = Self { pool };
        server.connection().await?;
        Ok(server)
    }

    /// Every statement is a transaction of its own.
    async fn connection(&self) -> Result<Connection> {
        Ok(Connection::new(self.pool.get().await?))
    }

    async fn session(&self) -> Result<Box<Session>> {
        let mut db = self.connection().await?;
        db.begin().await?;
        Ok(Box::new(Session { db, today: String::new() }))
    }
}

#[async_trait]
impl Database for SqlServer {
    async fn migrate(&self) -> Result<()> {
        migrations::run(self.connection().await?).await
    }

    async fn begin(&self) -> Result<Box<dyn Transaction>> {
        Ok(self.session().await?)
    }
}

#[async_trait]
impl UnitOfWork for Session {
    async fn commit(mut self: Box<Self>) -> Result<()> {
        self.db.commit().await
    }

    async fn rollback(mut self: Box<Self>) -> Result<()> {
        self.db.rollback().await
    }
}

#[async_trait]
impl Transaction for Session {
    async fn savepoint(&mut self) -> Result<()> {
        sql("save transaction attempt").run(&mut self.db).await?;
        Ok(())
    }

    async fn undo(&mut self) -> Result<()> {
        self.db.undo("attempt").await
    }
}

/// An enum as text.
fn name(value: impl Serialize) -> Result<String> {
    Ok(serde_json::to_value(value)?.as_str().unwrap_or_default().to_owned())
}

/// For statements that add a row only when there is none.
fn added(result: Result<u64>) -> Result<bool> {
    match result {
        Ok(_) => Ok(true),
        Err(Error::Unique(_)) => Ok(false),
        Err(error) => Err(error),
    }
}
