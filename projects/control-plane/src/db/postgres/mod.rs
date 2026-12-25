//! The implementation for PostgreSQL.

mod access;
mod accounts;
mod catalog;
mod experiments;
mod flags;
mod housekeeping;
mod installation;
mod keys;
mod monitoring;
mod organizations;
mod people;
mod projects;
mod publishing;
mod quotas;
mod requests;
mod row;
mod snapshots;
mod telemetry;

use std::time::Duration;

use async_trait::async_trait;
use serde::Serialize;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;

use super::{Database, Error, Result, Transaction, UnitOfWork};

/// Tells the replicas about new snapshots and keys.
const CHANNEL: &str = "biatec_snapshots";

#[derive(Debug, Clone)]
pub struct Postgres {
    pool: PgPool,
}

/// Implements the interfaces for changes.
struct Session(sqlx::Transaction<'static, sqlx::Postgres>);

impl Postgres {
    pub async fn connect(url: &str, connections: u32) -> Result<Self> {
        let options = PgPoolOptions::new()
            .max_connections(connections)
            .acquire_timeout(Duration::from_secs(5));
        Ok(Self { pool: options.connect(url).await? })
    }

    async fn session(&self) -> Result<Box<Session>> {
        Ok(Box::new(Session(self.pool.begin().await?)))
    }
}

#[async_trait]
impl Database for Postgres {
    async fn migrate(&self) -> Result<()> {
        let mut migrations = sqlx::migrate!();
        let done = migrations.set_ignore_missing(true).run(&self.pool).await;
        done.map_err(|error| Error::Other(error.to_string()))
    }

    async fn begin(&self) -> Result<Box<dyn Transaction>> {
        Ok(self.session().await?)
    }
}

#[async_trait]
impl UnitOfWork for Session {
    async fn commit(self: Box<Self>) -> Result<()> {
        Ok(self.0.commit().await?)
    }

    async fn rollback(self: Box<Self>) -> Result<()> {
        Ok(self.0.rollback().await?)
    }
}

#[async_trait]
impl Transaction for Session {
    async fn savepoint(&mut self) -> Result<()> {
        sqlx::query("savepoint attempt").execute(&mut *self.0).await?;
        Ok(())
    }

    async fn undo(&mut self) -> Result<()> {
        sqlx::query("rollback to savepoint attempt").execute(&mut *self.0).await?;
        Ok(())
    }
}

/// An enum as text.
fn name(value: impl Serialize) -> Result<String> {
    Ok(serde_json::to_value(value)?.as_str().unwrap_or_default().to_owned())
}

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        let text = error.to_string();
        match &error {
            sqlx::Error::RowNotFound => Self::NotFound,
            sqlx::Error::Database(e) if e.is_unique_violation() => Self::Unique(text),
            sqlx::Error::Database(e) if e.is_foreign_key_violation() => Self::ForeignKey(text),
            // Deadlock, or a query that took too long.
            sqlx::Error::Database(e) if matches!(e.code().as_deref(), Some("40P01" | "57014")) => {
                Self::Unavailable(text)
            }
            sqlx::Error::Database(e) if e.code().is_some_and(|code| code.starts_with("22")) => {
                Self::Data(text)
            }
            sqlx::Error::Io(_)
            | sqlx::Error::Tls(_)
            | sqlx::Error::PoolTimedOut
            | sqlx::Error::PoolClosed => Self::Unavailable(text),
            _ => Self::Other(text),
        }
    }
}
