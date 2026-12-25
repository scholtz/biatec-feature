use std::time::Duration;

use deadpool::managed::{self, Metrics, RecycleError, RecycleResult};
use mssql_rs::row::{Row, RowSchema};
use mssql_rs::{Client, Config};
use mssql_tds::connection::tds_client::{ExecuteOptions, ResultSet, StatementResult, TdsClient};
use mssql_tds::datatypes::sqltypes::SqlType;
use mssql_tds::error::Error as Tds;
use mssql_tds::message::parameters::rpc_parameters::{RpcParameter, StatusFlags};
use tokio::runtime::Handle;
use tokio::time::timeout;

use super::errors::error;
use super::statement::sql;
use crate::db::{Error, Result};

pub type Pool = managed::Pool<Manager>;

pub struct Manager(pub Config);

/// For each transaction. Without a limit, a statement waits for a lock forever. And after a
/// failover, the old server may keep its connections although it only reads. The options could
/// be different by default: the server has to say how many rows have changed, and an error of
/// one statement does not always end the transaction.
const PREPARE: &str = "set nocount, xact_abort, implicit_transactions off;
     set deadlock_priority normal;
     set transaction isolation level read committed;
     set lock_timeout 30000;
     if databasepropertyex(db_name(), 'Updateability') <> 'READ_WRITE'
         throw 50002, 'the database only reads', 1;";

impl managed::Manager for Manager {
    type Type = Client;
    type Error = Error;

    async fn create(&self) -> Result<Client> {
        let mut client = Box::pin(Client::connect(&self.0)).await.map_err(|e| match e {
            mssql_rs::Error::Tds(e) => error(e),
            e => Error::Other(e.to_string()),
        })?;
        execute(client.inner_mut(), PREPARE, vec![], None).await?;
        Ok(client)
    }

    /// The server also undoes what is open, and removes all settings.
    async fn recycle(&self, client: &mut Client, _: &Metrics) -> RecycleResult<Error> {
        if client.is_connection_dead() {
            return Err(RecycleError::message("the connection is closed"));
        }
        client.inner_mut().prepare_reset_connection(false);
        execute(client.inner_mut(), PREPARE, vec![], None).await?;
        Ok(())
    }
}

/// One that is given back to the pool only in a state in which others can use it.
pub struct Connection {
    /// Missing only while it is dropped.
    client: Option<managed::Object<Manager>>,
    transaction: bool,
    /// Why nothing more can be done in this transaction. The server ends it after some errors,
    /// and every later statement would then be a transaction of its own.
    failed: Option<String>,
    /// Seconds for each statement.
    pub limit: Option<u32>,
    /// Waits for the answer however long it takes, for work that depends on how much is stored.
    pub patient: bool,
}

/// Until a request gets a connection. The pool asks one idle connection after the other
/// whether it still works, and each of them could take that long.
const PATIENCE: Duration = Duration::from_secs(5);
/// For the answer to a statement, much more than one needs that waits for a lock. A server
/// that is gone without a word would otherwise keep the connection for many minutes.
const LONGEST: Duration = Duration::from_secs(120);

impl Connection {
    pub async fn take(pool: &Pool) -> Result<Self> {
        let Ok(client) = timeout(PATIENCE, pool.get()).await else {
            // The server may be gone without a word. The next request then opens a new one.
            pool.retain(|_, _| false);
            return Err(Error::Unavailable("no connection in time".into()));
        };
        Ok(Self::new(client?))
    }

    fn new(client: managed::Object<Manager>) -> Self {
        Self { client: Some(client), transaction: false, failed: None, limit: None, patient: false }
    }

    /// All rows of all results, and the number of changed ones.
    pub async fn send(&mut self, text: &str, values: Vec<SqlType>) -> Result<(Vec<Row>, u64)> {
        if let Some(reason) = &self.failed {
            return Err(Error::Other(format!("the transaction has failed before: {reason}")));
        }
        let result = self.send_anyway(text, values).await;
        if self.transaction
            && let Err(error) = &result
            // These end only the statement, and some callers go on.
            && !matches!(error, Error::Unique(_))
        {
            self.failed = Some(error.to_string());
        }
        result
    }

    async fn send_anyway(&mut self, text: &str, values: Vec<SqlType>) -> Result<(Vec<Row>, u64)> {
        let client = self.client.as_mut().expect("not dropped");
        let answer = execute(client.inner_mut(), text, values, self.limit);
        if self.patient {
            return answer.await;
        }
        let late = |_| Err(Error::Unavailable("no answer in time".into()));
        timeout(LONGEST, answer).await.unwrap_or_else(late)
    }

    pub async fn begin(&mut self) -> Result<()> {
        sql("begin transaction").run(self).await?;
        self.transaction = true;
        Ok(())
    }

    pub async fn commit(&mut self) -> Result<()> {
        sql("commit transaction").run(self).await?;
        self.transaction = false;
        Ok(())
    }

    pub async fn rollback(&mut self) -> Result<()> {
        self.send_anyway("if @@trancount > 0 rollback transaction", vec![]).await?;
        self.transaction = false;
        Ok(())
    }

    /// Fails when the server has ended the whole transaction.
    pub async fn undo(&mut self, savepoint: &str) -> Result<()> {
        self.send_anyway(&format!("rollback transaction {savepoint}"), vec![]).await?;
        self.failed = None;
        Ok(())
    }
}

impl Drop for Connection {
    /// Others may wait for the locks, so what is open cannot stay so until the next use.
    fn drop(&mut self) {
        let Some(client) = self.client.take().filter(|_| self.transaction) else { return };
        let mut open = Self::new(client);
        match Handle::try_current() {
            Ok(runtime) if !open.is_dead() => {
                runtime.spawn(async move {
                    if !matches!(timeout(PATIENCE, open.rollback()).await, Ok(Ok(()))) {
                        open.close();
                    }
                });
            }
            _ => open.close(),
        }
    }
}

impl Connection {
    fn is_dead(&self) -> bool {
        self.client.as_ref().is_none_or(|client| client.is_connection_dead())
    }

    /// The server then undoes what is open.
    fn close(&mut self) {
        drop(self.client.take().map(managed::Object::take));
    }
}

/// Makes the connection unusable when a statement is given up before its end: the answer
/// would still come.
struct Exchange<'a> {
    client: &'a mut TdsClient,
    complete: bool,
}

impl Drop for Exchange<'_> {
    fn drop(&mut self) {
        if !self.complete {
            self.client.mark_connection_dead();
        }
    }
}

/// The driver ends the statement on the server too when it takes longer than `limit` seconds.
async fn execute(
    client: &mut TdsClient,
    text: &str,
    values: Vec<SqlType>,
    limit: Option<u32>,
) -> Result<(Vec<Row>, u64)> {
    if client.is_connection_dead() {
        return Err(Error::Unavailable("the connection is closed".into()));
    }
    let mut exchange = Exchange { client, complete: false };
    // The futures of the driver are deep and large.
    let result = Box::pin(exchange_all(exchange.client, text, values, limit)).await;
    exchange.complete = true;
    result.map_err(error)
}

async fn exchange_all(
    client: &mut TdsClient,
    text: &str,
    values: Vec<SqlType>,
    limit: Option<u32>,
) -> Result<(Vec<Row>, u64), Tds> {
    let options = ExecuteOptions { timeout: limit, ..Default::default() };
    client.close_query().await?;
    let mut answer = if values.is_empty() {
        client.execute(text.into(), options).await?
    } else {
        let name = |index| Some(format!("@P{}", index + 1));
        let values = values.into_iter().enumerate();
        let values =
            values.map(|(index, value)| RpcParameter::new(name(index), StatusFlags::NONE, value));
        client.execute_sp_executesql(text.into(), values.collect(), options).await?
    };
    let (mut rows, mut changed) = (vec![], 0);
    loop {
        match answer {
            StatementResult::Rows => {
                let schema = RowSchema::from_metadata(client.get_metadata());
                while let Some(values) = client.next_row().await? {
                    rows.push(Row::from_schema(schema.clone(), values));
                }
            }
            StatementResult::NoRows { rows_affected } => changed += rows_affected.unwrap_or(0),
            StatementResult::End => return Ok((rows, changed)),
        }
        answer = client.advance().await?;
    }
}
