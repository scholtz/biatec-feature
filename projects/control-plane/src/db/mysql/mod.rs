//! The implementation for MySQL 8.4.

mod access;
mod accounts;
mod alerts;
mod billing;
mod catalog;
mod experiments;
mod feedback;
mod flags;
mod git_sources;
mod groups;
mod housekeeping;
mod installation;
mod keys;
mod mail;
mod metering;
mod monitoring;
mod organizations;
mod people;
mod projects;
mod provisioning;
mod publishing;
mod quotas;
mod requests;
mod roles;
mod row;
mod schedules;
mod snapshots;
mod telemetry;
mod warehouses;
mod webhooks;

use std::time::Duration;

use async_trait::async_trait;
use serde::Serialize;
use sqlx::MySqlPool;
use sqlx::mysql::{MySqlConnectOptions, MySqlPoolOptions};

use super::{Database, Error, Result, Transaction, UnitOfWork};

#[derive(Debug, Clone)]
pub struct MySql {
    pool: MySqlPool,
}

/// Implements the interfaces for changes.
struct Session(sqlx::Transaction<'static, sqlx::MySql>);

impl MySql {
    pub async fn connect(url: &str, connections: u32) -> Result<Self> {
        // The driver also sets UTC as the time zone, and `||` as the operator for texts.
        let options: MySqlConnectOptions = url.parse()?;
        let options = options.charset("utf8mb4").collation("utf8mb4_0900_bin");
        let pool = MySqlPoolOptions::new()
            .max_connections(connections)
            .acquire_timeout(Duration::from_secs(5))
            .after_connect(|connection, _| {
                Box::pin(async move {
                    // What PostgreSQL does too: changes of others are visible after a lock
                    // was waited for, and values that do not fit are errors.
                    let settings = "set session transaction isolation level read committed;
                         set session sql_mode = concat(@@sql_mode, ',STRICT_ALL_TABLES')";
                    sqlx::raw_sql(settings).execute(&mut *connection).await?;
                    sqlx::raw_sql(USUAL_LIMITS).execute(connection).await?;
                    Ok(())
                })
            })
            // Those of `Results::limit_time` must not stay for the next transaction. And a
            // server that was replaced by another one may keep its connections, but it only
            // reads. A new connection finds the other one.
            .after_release(|connection, _| {
                Box::pin(async move {
                    sqlx::raw_sql(USUAL_LIMITS).execute(&mut *connection).await?;
                    let writes = sqlx::query_scalar(
                        "select not (@@global.read_only or @@global.innodb_read_only)",
                    );
                    writes.fetch_one(connection).await
                })
            });
        Ok(Self { pool: pool.connect_with(options).await? })
    }

    async fn session(&self) -> Result<Box<Session>> {
        Ok(Box::new(Session(self.pool.begin().await?)))
    }
}

/// Milliseconds for a query, and seconds that a statement waits for a lock.
const USUAL_LIMITS: &str =
    "set session max_execution_time = 0, session innodb_lock_wait_timeout = 30";

#[async_trait]
impl Database for MySql {
    async fn migrate(&self) -> Result<()> {
        let mut migrations = sqlx::migrate!("migrations/mysql");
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

/// MySQL cannot prepare these statements.
#[async_trait]
impl Transaction for Session {
    async fn savepoint(&mut self) -> Result<()> {
        sqlx::raw_sql("savepoint attempt").execute(&mut *self.0).await?;
        Ok(())
    }

    async fn undo(&mut self) -> Result<()> {
        sqlx::raw_sql("rollback to savepoint attempt").execute(&mut *self.0).await?;
        Ok(())
    }
}

/// An enum as text.
fn name(value: impl Serialize) -> Result<String> {
    Ok(serde_json::to_value(value)?.as_str().unwrap_or_default().to_owned())
}

/// For statements that add a row only when there is none. `insert ignore` would also ignore
/// other errors, and the number of changed rows is the same in both cases.
fn added<T>(result: Result<T, sqlx::Error>) -> Result<bool> {
    match result.map_err(Error::from) {
        Ok(_) => Ok(true),
        Err(Error::Unique(_)) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Which kind of error a number is.
pub(super) fn meaning(number: u16) -> fn(String) -> Error {
    match number {
        // Too many connections (1203 and 1226 are limits of the account), shutdown, too long
        // for a lock, deadlock, a server that only reads, stopped, too long for a query, or a
        // connection that the server has closed.
        1040 | 1053 | 1203 | 1205 | 1213 | 1226 | 1290 | 1317 | 1836 | 3024 | 4031 => {
            Error::Unavailable
        }
        // Null, out of range, no date, wrong characters, too long, a date or a number out of
        // range in a calculation, no valid JSON or too many levels of it, or a check that
        // failed. What does not fit becomes null in `json_table`.
        1048 | 1264 | 1292 | 1366 | 1406 | 1441 | 1690 | 3140 | 3141 | 3150 | 3151 | 3157
        | 3819 => Error::Data,
        _ => Error::Other,
    }
}
