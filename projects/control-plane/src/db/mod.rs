//! Access to the database. The rest of the control plane does not know the driver.
//!
//! The interface is the one of `sqlx`, but values, rows and errors have types of their
//! own, so that other database engines can be added next to PostgreSQL.

mod error;
mod postgres;
mod row;
mod value;

use std::future::Future;
use std::marker::PhantomData;
use std::time::Duration;

pub use error::{Error, Result};
pub use postgres::migrate;
pub use row::{Column, FromRow, RawJson, Row};
use sqlx::PgPool;
use sqlx::postgres::PgListener;
pub use value::{Bind, Json, Param};

/// A pool of connections. Statements that use it directly are transactions of their own.
#[derive(Clone, Debug)]
pub enum Db {
    Postgres(PgPool),
}

/// A transaction. Without `commit`, nothing of it stays.
pub enum Tx {
    Postgres(sqlx::Transaction<'static, sqlx::Postgres>),
}

impl From<PgPool> for Db {
    fn from(pool: PgPool) -> Self {
        Self::Postgres(pool)
    }
}

impl Db {
    pub async fn connect(url: &str, connections: u32) -> Result<Self> {
        Ok(Self::Postgres(postgres::connect(url, connections).await?))
    }

    /// Open connections, and how many of them nobody uses now.
    pub fn connections(&self) -> (usize, usize) {
        match self {
            Self::Postgres(pool) => (pool.size() as usize, pool.num_idle()),
        }
    }

    pub async fn begin(&self) -> Result<Tx> {
        match self {
            Self::Postgres(pool) => Ok(Tx::Postgres(pool.begin().await?)),
        }
    }

    /// Hears of `Tx::notify` on all replicas.
    pub async fn listen(&self, channel: &str) -> Result<Listener> {
        match self {
            Self::Postgres(pool) => {
                let mut listener = PgListener::connect_with(pool).await?;
                listener.listen(channel).await?;
                Ok(Listener::Postgres(Box::new(listener)))
            }
        }
    }
}

impl Tx {
    pub async fn commit(self) -> Result<()> {
        match self {
            Self::Postgres(tx) => Ok(tx.commit().await?),
        }
    }

    pub async fn rollback(self) -> Result<()> {
        match self {
            Self::Postgres(tx) => Ok(tx.rollback().await?),
        }
    }

    /// `undo` returns to this point. A later call replaces it.
    pub async fn savepoint(&mut self) -> Result<()> {
        query("savepoint attempt").execute(self).await.map(|_| ())
    }

    pub async fn undo(&mut self) -> Result<()> {
        query("rollback to savepoint attempt").execute(self).await.map(|_| ())
    }

    /// Delivered to the listeners when the transaction commits.
    pub async fn notify(&mut self, channel: &str) -> Result<()> {
        query("select pg_notify($1, '')").bind(channel).execute(self).await.map(|_| ())
    }

    /// Only one transaction with the same number goes on. Others wait for its end.
    pub async fn lock_number(&mut self, number: i64) -> Result<()> {
        query("select pg_advisory_xact_lock($1)").bind(number).execute(self).await.map(|_| ())
    }

    /// Every following statement of this transaction has to end within this time.
    pub async fn limit_time(&mut self, time: Duration) -> Result<()> {
        query("select set_config('statement_timeout', $1, true)")
            .bind(time.as_millis().to_string())
            .execute(self)
            .await
            .map(|_| ())
    }
}

pub enum Listener {
    Postgres(Box<PgListener>),
}

impl Listener {
    /// Returns after a notification, or when this time is over. False when the
    /// connection is lost.
    pub async fn wait(&mut self, time: Duration) -> Result<bool> {
        match self {
            Self::Postgres(listener) => match tokio::time::timeout(time, listener.try_recv()).await
            {
                Ok(notification) => Ok(notification?.is_some()),
                Err(_) => Ok(true),
            },
        }
    }
}

/// Where a statement runs: `&Db` or `&mut Tx`.
pub trait Executor: Send {
    fn all(self, statement: Statement) -> impl Future<Output = Result<Vec<Row>>> + Send;
    fn first(self, statement: Statement) -> impl Future<Output = Result<Option<Row>>> + Send;
    /// The number of rows that it has changed.
    fn run(self, statement: Statement) -> impl Future<Output = Result<u64>> + Send;
}

/// Runs a method of the driver, which has the same name for a pool and a transaction.
macro_rules! executor {
    ($type:ty, |$self:ident| $postgres:expr) => {
        impl Executor for $type {
            async fn all($self, statement: Statement) -> Result<Vec<Row>> {
                postgres::all($postgres, statement).await
            }

            async fn first($self, statement: Statement) -> Result<Option<Row>> {
                postgres::first($postgres, statement).await
            }

            async fn run($self, statement: Statement) -> Result<u64> {
                postgres::run($postgres, statement).await
            }
        }
    };
}
executor!(&Db, |self| match self {
    Db::Postgres(pool) => pool,
});
executor!(&mut Tx, |self| match self {
    Tx::Postgres(tx) => &mut **tx,
});

pub struct Statement {
    sql: &'static str,
    /// Or why one of them could not be converted.
    values: Result<Vec<Param>>,
}

impl Statement {
    fn bind(&mut self, value: impl Bind) {
        if let Ok(values) = &mut self.values {
            match value.param() {
                Ok(value) => values.push(value),
                Err(error) => self.values = Err(error),
            }
        }
    }
}

fn statement(sql: &'static str) -> Statement {
    Statement { sql, values: Ok(Vec::new()) }
}

/// A statement whose rows nobody needs.
pub struct Query(Statement);

pub fn query(sql: &'static str) -> Query {
    Query(statement(sql))
}

impl Query {
    #[must_use]
    pub fn bind(mut self, value: impl Bind) -> Self {
        self.0.bind(value);
        self
    }

    pub async fn execute(self, on: impl Executor) -> Result<u64> {
        on.run(self.0).await
    }
}

/// A statement whose rows become `T`.
pub struct Rows<T>(Statement, PhantomData<fn() -> T>);

pub fn query_as<T: FromRow>(sql: &'static str) -> Rows<T> {
    Rows(statement(sql), PhantomData)
}

/// Only the first column.
pub struct Scalars<T>(Rows<(T,)>);

pub fn query_scalar<T: Column>(sql: &'static str) -> Scalars<T> {
    Scalars(query_as(sql))
}

impl<T: FromRow> Rows<T> {
    #[must_use]
    pub fn bind(mut self, value: impl Bind) -> Self {
        self.0.bind(value);
        self
    }

    pub async fn fetch_all(self, on: impl Executor) -> Result<Vec<T>> {
        on.all(self.0).await?.iter().map(T::from_row).collect()
    }

    pub async fn fetch_optional(self, on: impl Executor) -> Result<Option<T>> {
        on.first(self.0).await?.as_ref().map(T::from_row).transpose()
    }

    pub async fn fetch_one(self, on: impl Executor) -> Result<T> {
        self.fetch_optional(on).await?.ok_or(Error::NotFound)
    }
}

impl<T: Column> Scalars<T> {
    #[must_use]
    pub fn bind(self, value: impl Bind) -> Self {
        Self(self.0.bind(value))
    }

    pub async fn fetch_all(self, on: impl Executor) -> Result<Vec<T>> {
        Ok(self.0.fetch_all(on).await?.into_iter().map(|(value,)| value).collect())
    }

    pub async fn fetch_optional(self, on: impl Executor) -> Result<Option<T>> {
        Ok(self.0.fetch_optional(on).await?.map(|(value,)| value))
    }

    pub async fn fetch_one(self, on: impl Executor) -> Result<T> {
        Ok(self.0.fetch_one(on).await?.0)
    }
}
