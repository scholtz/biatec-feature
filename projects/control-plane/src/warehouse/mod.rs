//! Sends the data of organizations to their data warehouses, once for each finished day.
//! The rest of the program knows only `Warehouse`, with one implementation per product.

mod clickhouse;

use std::fmt::Write;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use biatec_proto::clock::Clock;
use biatec_proto::sha256;
use serde_json::Value;
use time::{Date, Month};
use tokio::task::JoinSet;
use tokio::time::Instant;
use tracing::warn;

pub use self::clickhouse::ClickHouse;
use crate::billing;
use crate::db::{Database, WarehouseRecord};
use crate::error::Result;
use crate::webhooks::Targets;

const EVERY: Duration = Duration::from_secs(600);
/// How long one replica keeps the right to send for one warehouse.
const LEASE: i64 = 3600;
/// Seconds after midnight until a day is taken as complete: edges may still hold events.
const SETTLE: i64 = 3600;
/// Most days that one round sends to one warehouse.
const DAYS: usize = 30;
/// After this long, a warehouse gets no further day in the same round.
const TURN: Duration = Duration::from_secs(120);
/// Warehouses that are sent to at the same time.
const SIMULTANEOUS: usize = 8;
/// Rows in one request.
pub const BATCH: i64 = 500;

pub const KINDS: &[&str] = &["clickhouse"];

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
    #[error("the table {0} does not exist")]
    MissingTable(&'static str),
    #[error("the data cannot be read at the moment")]
    Internal,
}

#[async_trait]
pub trait Warehouse: Send + Sync {
    /// Whether it can be signed in to, and has the tables.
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
}

impl Connect for Http {
    fn open(
        &self,
        warehouse: &WarehouseRecord,
    ) -> std::result::Result<Box<dyn Warehouse>, WarehouseError> {
        match warehouse.kind.as_str() {
            "clickhouse" => Ok(Box::new(ClickHouse::open(self.targets, warehouse)?)),
            _ => Err(WarehouseError::Settings),
        }
    }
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
    until: i64,
    through: String,
}

/// Why sending stopped before all was sent.
enum Stop {
    /// The warehouse was changed or deleted, or another sends now.
    Revoked,
    Failed(WarehouseError),
}

impl Exporter {
    /// Safe to run on every replica. Never returns.
    pub async fn run(self: Arc<Self>) {
        loop {
            if let Err(error) = self.export().await {
                warn!(%error, "nothing is sent to data warehouses");
            }
            tokio::time::sleep(EVERY).await;
        }
    }

    pub async fn export(&self) -> Result<()> {
        let blocked: Vec<String> = self
            .db
            .all_organizations()
            .await?
            .into_iter()
            .filter(|o| o.blocked)
            .map(|o| o.key)
            .collect();
        // Several at once, so that a slow one does not keep the others waiting.
        let mut sending = JoinSet::new();
        for warehouse in self.db.warehouses().await? {
            if blocked.contains(&warehouse.organization) {
                continue;
            }
            while sending.len() >= SIMULTANEOUS {
                sending.join_next().await;
            }
            let exporter = self.clone();
            sending.spawn(async move {
                if let Err(error) = exporter.send(&warehouse).await {
                    warn!(%error, organization = warehouse.organization, "not sent");
                }
            });
        }
        while sending.join_next().await.is_some() {}
        Ok(())
    }

    /// The days that are finished and not sent. A new warehouse starts with the last one.
    fn due(&self, through: &str) -> Vec<Date> {
        let now = self.clock.unix();
        let today = billing::today(&*self.clock);
        let back = if now.rem_euclid(86_400) >= SETTLE { 1 } else { 2 };
        let last = today.saturating_sub(time::Duration::days(back));
        let mut day = match date(through) {
            Some(sent) => sent.next_day(),
            None => Some(last),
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
        if self.due(&warehouse.exported_through).is_empty()
            || !self.db.claim_warehouse(warehouse.id, now, until).await?
        {
            return Ok(());
        }
        // Another replica may have sent some since the list was read.
        let current = self.db.warehouses().await?;
        let Some(warehouse) = current.into_iter().find(|w| w.id == warehouse.id) else {
            return Ok(());
        };
        let due = self.due(&warehouse.exported_through);
        // A new warehouse keeps its first day, also when sending it fails until tomorrow.
        let mut through = warehouse.exported_through.clone();
        if through.is_empty() {
            let before = due.first().and_then(|day| day.previous_day());
            through = before.map(billing::day).unwrap_or_default();
        }
        let mut claim = Claim { warehouse, until, through };
        let (problem, failure) = match self.send_days(&mut claim, due).await {
            Ok(()) => (String::new(), None),
            Err(Ok(Stop::Revoked)) => return Ok(()),
            Err(Ok(Stop::Failed(error))) => (error.to_string(), None),
            Err(Err(error)) => (WarehouseError::Internal.to_string(), Some(error)),
        };
        let Claim { warehouse, until, through } = claim;
        self.db.settle_warehouse(warehouse.id, until, &through, &problem).await?;
        failure.map_or(Ok(()), Err)
    }

    /// The outer error is one of this program, such as of its database.
    async fn send_days(
        &self,
        claim: &mut Claim,
        days: Vec<Date>,
    ) -> std::result::Result<(), Result<Stop>> {
        let started = Instant::now();
        for day in days {
            let day = billing::day(day);
            self.send_day(claim, &day).await?;
            claim.through = day;
            if started.elapsed() >= TURN {
                break;
            }
        }
        Ok(())
    }

    async fn send_day(
        &self,
        claim: &mut Claim,
        day: &str,
    ) -> std::result::Result<(), Result<Stop>> {
        let failed = |error| Ok(Stop::Failed(error));
        let target = self.connect.open(&claim.warehouse).map_err(failed)?;
        for table in Table::ALL {
            let mut offset = 0;
            loop {
                // Before every request, so that nothing more goes to a warehouse that was
                // changed or deleted. Also saves the days that are done.
                let until = (self.clock.unix() + LEASE).max(claim.until + 1);
                let id = claim.warehouse.id;
                let held = self.db.hold_warehouse(id, claim.until, until, &claim.through).await;
                if !held.map_err(|error| Err(error.into()))? {
                    return Err(Ok(Stop::Revoked));
                }
                claim.until = until;

                let organization = &claim.warehouse.organization;
                let rows = self.page(organization, table, day, offset).await.map_err(Err)?;
                if rows.is_empty() {
                    break;
                }
                // The same for the same rows, also when the warehouse is deleted and entered
                // again. Rows that differ, such as late ones, are not taken for the same.
                let content: String = sha256(Value::from(rows.clone()).to_string()).iter().fold(
                    String::new(),
                    |mut hex, byte| {
                        let _ = write!(hex, "{byte:02x}");
                        hex
                    },
                );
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
        table: Table,
        day: &str,
        offset: i64,
    ) -> Result<Vec<Value>> {
        Ok(match table {
            Table::Exposures => {
                values(&self.db.exported_exposures(organization, day, offset, BATCH).await?)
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
