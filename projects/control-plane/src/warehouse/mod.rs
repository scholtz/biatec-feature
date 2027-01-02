//! Sends the data of organizations to their data warehouses, once for each finished day.
//! The rest of the program knows only `Warehouse`, with one implementation per product.

mod bigquery;
mod clickhouse;

use std::fmt::Write;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use biatec_proto::clock::Clock;
use biatec_proto::sha256;
use reqwest::Response;
use serde_json::Value;
use time::{Date, Month};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tracing::warn;
use uuid::Uuid;

pub use self::bigquery::{BigQuery, Google};
pub use self::clickhouse::ClickHouse;
use crate::billing;
use crate::db::{Database, WarehouseRecord};
use crate::error::Result;
use crate::messages::Message;
use crate::webhooks::Targets;

const EVERY: Duration = Duration::from_secs(600);
/// How long one replica keeps the right to send for one warehouse.
const LEASE: i64 = 3600;
/// Seconds after midnight until a day is taken as complete: edges may still hold events.
const SETTLE: i64 = 3600;
/// Most days that one round sends to one warehouse.
const DAYS: usize = 30;
/// Reads of rows at the same time, so that sending leaves the database to others.
static READS: Semaphore = Semaphore::const_new(4);
/// Seconds until a warehouse that failed is tried again, so that the tables before the one
/// that fails are not sent over and over. Saving its settings tries in the next round.
const RETRY: i64 = 3 * 3600;
/// Rows in one request.
pub const BATCH: i64 = 500;

pub const KINDS: &[&str] = &["clickhouse", "bigquery"];

/// The tables that the customer creates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Table {
    Exposures,
    Events,
    Evaluations,
}

impl Table {
    pub const ALL: [Table; 3] = [Table::Exposures, Table::Events, Table::Evaluations];

    pub fn name(self) -> &'static str {
        match self {
            Self::Exposures => "biatec_exposures",
            Self::Events => "biatec_events",
            Self::Evaluations => "biatec_evaluations",
        }
    }

    /// The columns that a table must have. Events with custom fields also have `fields`,
    /// which is optional: tables from before do not have it, and their rows arrive without.
    pub fn columns(self) -> &'static [&'static str] {
        match self {
            Self::Exposures => &[
                "project",
                "environment",
                "experiment",
                "experiment_id",
                "flag",
                "unit",
                "variant",
                "multiple",
                "at",
            ],
            Self::Events => &["project", "environment", "name", "unit", "value", "at"],
            Self::Evaluations => &["project", "environment", "flag", "variant", "day", "count"],
        }
    }
}

/// What went wrong, without what the other side wrote: that could come from any address.
#[derive(Debug, thiserror::Error)]
pub enum WarehouseError {
    #[error("the settings or the address are not allowed")]
    Settings,
    #[error("the warehouse cannot be reached")]
    Unreachable,
    #[error("the warehouse refused the request with status {0}")]
    Refused(u16),
    #[error("the table {0} does not exist there, or the database or dataset is wrong")]
    MissingTable(&'static str),
    #[error("the table {0} does not have the expected columns")]
    Columns(&'static str),
    #[error("the warehouse did not accept the rows")]
    Rows,
    #[error("the data cannot be read at the moment")]
    Internal,
}

impl WarehouseError {
    /// What is stored, so that it can be told later in the language of the reader.
    pub fn code(&self) -> String {
        match self {
            Self::Settings => "settings".into(),
            Self::Unreachable => "unreachable".into(),
            Self::Refused(status) => format!("refused {status}"),
            Self::MissingTable(table) => format!("table {table}"),
            Self::Columns(table) => format!("columns {table}"),
            Self::Rows => "rows".into(),
            Self::Internal => "internal".into(),
        }
    }

    pub fn message(&self) -> Message {
        message_of(&self.code()).unwrap_or(Message::WarehouseInternal)
    }
}

/// `None` for what an earlier version stored, which is its text.
pub fn message_of(code: &str) -> Option<Message> {
    let (name, about) = code.split_once(' ').unwrap_or((code, ""));
    Some(match name {
        "settings" if about.is_empty() => Message::WarehouseSettingsRefused,
        "unreachable" if about.is_empty() => Message::WarehouseUnreachable,
        "refused" => Message::WarehouseRefused { status: about.to_owned().into() },
        "table" => Message::WarehouseMissingTable { table: about.to_owned().into() },
        "columns" => Message::WarehouseColumns { table: about.to_owned().into() },
        "rows" if about.is_empty() => Message::WarehouseRows,
        "internal" if about.is_empty() => Message::WarehouseInternal,
        _ => return None,
    })
}

#[async_trait]
pub trait Warehouse: Send + Sync {
    /// Whether it can be signed in to, has the tables with their columns, and, where that can
    /// be asked without writing, may be written to.
    async fn check(&self) -> std::result::Result<(), WarehouseError>;

    /// Appends rows. The same token is used when the same rows are sent again, so that the
    /// warehouse can leave them out.
    async fn insert(
        &self,
        table: Table,
        token: &str,
        rows: &[Value],
    ) -> std::result::Result<(), WarehouseError>;
}

pub trait Connect: Send + Sync {
    fn open(
        &self,
        warehouse: &WarehouseRecord,
    ) -> std::result::Result<Box<dyn Warehouse>, WarehouseError>;
}

/// Reaches warehouses over HTTP, with the same limits on addresses as webhooks.
pub struct Http {
    pub targets: Targets,
    /// Where BigQuery is.
    pub google: Google,
}

impl Connect for Http {
    fn open(
        &self,
        warehouse: &WarehouseRecord,
    ) -> std::result::Result<Box<dyn Warehouse>, WarehouseError> {
        match warehouse.kind.as_str() {
            "clickhouse" => Ok(Box::new(ClickHouse::open(self.targets, warehouse)?)),
            "bigquery" => Ok(Box::new(BigQuery::open(&self.google, warehouse)?)),
            _ => Err(WarehouseError::Settings),
        }
    }
}

/// The start of an answer: however long the other side makes it, no more than `limit` bytes
/// and one more, which tells that it was longer.
async fn start_of(
    mut answer: Response,
    limit: usize,
) -> std::result::Result<Vec<u8>, WarehouseError> {
    let mut start = Vec::new();
    while start.len() <= limit {
        match answer.chunk().await.map_err(|_| WarehouseError::Unreachable)? {
            Some(chunk) => {
                start.extend_from_slice(&chunk[..chunk.len().min(limit + 1 - start.len())]);
            }
            None => break,
        }
    }
    Ok(start)
}

#[derive(Clone)]
pub struct Exporter {
    pub db: Arc<dyn Database>,
    pub connect: Arc<dyn Connect>,
    pub clock: Arc<dyn Clock>,
}

/// The right to send for one warehouse, and how far that got.
struct Claim {
    warehouse: WarehouseRecord,
    holder: String,
    until: i64,
    through: String,
}

/// Why sending stopped before all was sent.
enum Stop {
    /// The warehouse was changed or deleted, its organization is blocked, or another sends now.
    Revoked,
    Failed(WarehouseError),
}

impl Exporter {
    /// Safe to run on every replica. Never returns.
    pub async fn run(self: Arc<Self>) {
        loop {
            // A round does not wait for the one before, so that a slow warehouse delays only
            // itself. Its claim keeps it from being sent to twice.
            match self.start().await {
                Ok(mut sending) => sending.detach_all(),
                Err(error) => warn!(%error, "nothing is sent to data warehouses"),
            }
            tokio::time::sleep(EVERY).await;
        }
    }

    /// Sends what is due, and waits until that is done.
    pub async fn export(&self) -> Result<()> {
        let mut sending = self.start().await?;
        while sending.join_next().await.is_some() {}
        Ok(())
    }

    async fn blocked(&self) -> Result<Vec<String>> {
        let all = self.db.all_organizations().await?;
        Ok(all.into_iter().filter(|o| o.blocked).map(|o| o.key).collect())
    }

    /// One task for each warehouse.
    async fn start(&self) -> Result<JoinSet<()>> {
        let blocked = self.blocked().await?;
        let mut sending = JoinSet::new();
        for warehouse in self.db.warehouses().await? {
            if blocked.contains(&warehouse.organization) {
                continue;
            }
            let exporter = self.clone();
            sending.spawn(async move {
                if let Err(error) = exporter.send(&warehouse).await {
                    warn!(%error, organization = warehouse.organization, "not sent");
                }
            });
        }
        Ok(sending)
    }

    /// The days that are finished and not sent.
    fn due(&self, warehouse: &WarehouseRecord) -> Vec<Date> {
        let now = self.clock.unix();
        let today = billing::today(&*self.clock);
        let back = if now.rem_euclid(86_400) >= SETTLE { 1 } else { 2 };
        let last = today.saturating_sub(time::Duration::days(back));
        let mut day = match date(&warehouse.exported_through) {
            Some(sent) => sent.next_day(),
            None => date(&warehouse.first_day),
        };
        let mut due = Vec::new();
        while let Some(next) = day.filter(|d| *d <= last && due.len() < DAYS) {
            due.push(next);
            day = next.next_day();
        }
        due
    }

    async fn send(&self, warehouse: &WarehouseRecord) -> Result<()> {
        let now = self.clock.unix();
        let until = now + LEASE;
        let holder = Uuid::new_v4().to_string();
        if self.due(warehouse).is_empty()
            || !self.db.claim_warehouse(warehouse.id, &holder, now, until).await?
        {
            return Ok(());
        }
        // Another replica may have sent some since the list was read.
        let current = match self.db.warehouses().await {
            Ok(current) => current,
            Err(error) => {
                let through = &warehouse.exported_through;
                let problem = WarehouseError::Internal.code();
                self.db.settle_warehouse(warehouse.id, &holder, through, &problem, 0).await?;
                return Err(error.into());
            }
        };
        let Some(warehouse) = current.into_iter().find(|w| w.id == warehouse.id) else {
            return Ok(());
        };
        let due = self.due(&warehouse);
        let through = warehouse.exported_through.clone();
        let mut claim = Claim { warehouse, holder, until, through };
        let (problem, failure) = match self.send_days(&mut claim, due).await {
            Ok(()) => (String::new(), None),
            // Releases only a right that is still held, as when the organization is blocked.
            Err(Ok(Stop::Revoked)) => (String::new(), None),
            Err(Ok(Stop::Failed(error))) => (error.code(), None),
            Err(Err(error)) => (WarehouseError::Internal.code(), Some(error)),
        };
        // Only a warehouse that failed waits: a failure of this program's own is tried next round.
        let retry_at = match problem.is_empty() || failure.is_some() {
            true => 0,
            false => self.clock.unix() + RETRY,
        };
        let Claim { warehouse, holder, through, .. } = claim;
        self.db.settle_warehouse(warehouse.id, &holder, &through, &problem, retry_at).await?;
        failure.map_or(Ok(()), Err)
    }

    /// The outer error is one of this program, such as of its database.
    async fn send_days(
        &self,
        claim: &mut Claim,
        days: Vec<Date>,
    ) -> std::result::Result<(), Result<Stop>> {
        // Nothing is sent while a table is missing, which would have to be sent again.
        let failed = |error| Ok(Stop::Failed(error));
        let target = self.connect.open(&claim.warehouse).map_err(failed)?;
        target.check().await.map_err(failed)?;
        let marked = self.db.mark_multiple(&claim.warehouse.organization).await;
        marked.map_err(|error| Err(error.into()))?;
        for day in days {
            let day = billing::day(day);
            self.send_day(target.as_ref(), claim, &day).await?;
            claim.through = day;
        }
        Ok(())
    }

    async fn send_day(
        &self,
        target: &dyn Warehouse,
        claim: &mut Claim,
        day: &str,
    ) -> std::result::Result<(), Result<Stop>> {
        let failed = |error| Ok(Stop::Failed(error));
        for table in Table::ALL {
            let mut offset = 0;
            loop {
                let organization = &claim.warehouse.organization;
                let reading = READS.acquire().await;
                let since = &claim.warehouse.first_day;
                let page = self.page(organization, since, table, day, offset);
                let rows = page.await.map_err(Err)?;
                drop(reading);
                if rows.is_empty() {
                    break;
                }
                // Before every request, so that nothing more goes to a warehouse that was
                // changed or deleted. Also saves the days that are done.
                let until = (self.clock.unix() + LEASE).max(claim.until + 1);
                let id = claim.warehouse.id;
                let held = self.db.hold_warehouse(id, &claim.holder, until, &claim.through).await;
                if !held.map_err(|error| Err(error.into()))? {
                    return Err(Ok(Stop::Revoked));
                }
                claim.until = until;
                let organization = &claim.warehouse.organization;
                // The same for the same rows, also when the warehouse is deleted and entered
                // again. Rows that differ, such as late ones, are not taken for the same.
                let content = hex(&sha256(Value::from(rows.clone()).to_string()));
                let kind = &claim.warehouse.kind;
                let name = table.name();
                let token = format!("{organization}:{kind}:{day}:{name}:{offset}:{content}");
                target.insert(table, &token, &rows).await.map_err(failed)?;
                offset += BATCH;
            }
        }
        Ok(())
    }

    async fn page(
        &self,
        organization: &str,
        since: &str,
        table: Table,
        day: &str,
        offset: i64,
    ) -> Result<Vec<Value>> {
        Ok(match table {
            Table::Exposures => {
                let rows = self.db.exported_exposures(organization, since, day, offset, BATCH);
                values(&rows.await?)
            }
            Table::Events => {
                values(&self.db.exported_events(organization, day, offset, BATCH).await?)
            }
            Table::Evaluations => {
                values(&self.db.exported_evaluations(organization, day, offset, BATCH).await?)
            }
        })
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut hex, byte| {
        let _ = write!(hex, "{byte:02x}");
        hex
    })
}

fn values<T: serde::Serialize>(rows: &[T]) -> Vec<Value> {
    rows.iter().filter_map(|row| serde_json::to_value(row).ok()).collect()
}

/// From `2027-01-31`.
fn date(text: &str) -> Option<Date> {
    let mut parts = text.splitn(3, '-');
    let year = parts.next()?.parse().ok()?;
    let month = Month::try_from(parts.next()?.parse::<u8>().ok()?).ok()?;
    Date::from_calendar_date(year, month, parts.next()?.parse().ok()?).ok()
}
