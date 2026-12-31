//! Sends the data of organizations to their data warehouses, once for each finished day.
//! The rest of the program knows only `Warehouse`, with one implementation per product.

mod clickhouse;

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use biatec_proto::clock::Clock;
use serde_json::Value;
use time::{Date, Month};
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

pub struct Exporter {
    pub db: Arc<dyn Database>,
    pub connect: Arc<dyn Connect>,
    pub clock: Arc<dyn Clock>,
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
        for warehouse in self.db.warehouses().await? {
            if blocked.contains(&warehouse.organization) {
                continue;
            }
            // One that fails does not keep the others waiting.
            if let Err(error) = self.send(&warehouse).await {
                warn!(%error, organization = warehouse.organization, "not sent");
            }
        }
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
        let due = self.due(&warehouse.exported_through);
        let now = self.clock.unix();
        if due.is_empty() || !self.db.claim_warehouse(warehouse.id, now, now + LEASE).await? {
            return Ok(());
        }
        // Another replica may have sent some since the list was read.
        let current = self.db.warehouses().await?;
        let Some(warehouse) = current.into_iter().find(|w| w.id == warehouse.id) else {
            return Ok(());
        };
        let mut through = warehouse.exported_through.clone();
        let mut problem = String::new();
        for day in self.due(&through) {
            let day = billing::day(day);
            match self.send_day(&warehouse, &day).await? {
                Ok(()) => through = day,
                Err(error) => {
                    problem = error.to_string();
                    break;
                }
            }
        }
        self.db.settle_warehouse(warehouse.id, &through, &problem).await?;
        Ok(())
    }

    async fn send_day(
        &self,
        warehouse: &WarehouseRecord,
        day: &str,
    ) -> Result<std::result::Result<(), WarehouseError>> {
        let target = match self.connect.open(warehouse) {
            Ok(target) => target,
            Err(error) => return Ok(Err(error)),
        };
        let organization = &warehouse.organization;
        for table in Table::ALL {
            let mut offset = 0;
            loop {
                let rows = match table {
                    Table::Exposures => {
                        values(&self.db.exported_exposures(organization, day, offset, BATCH).await?)
                    }
                    Table::Events => {
                        values(&self.db.exported_events(organization, day, offset, BATCH).await?)
                    }
                    Table::Evaluations => values(
                        &self.db.exported_evaluations(organization, day, offset, BATCH).await?,
                    ),
                };
                if rows.is_empty() {
                    break;
                }
                // The same also when the warehouse is deleted and entered again.
                let kind = &warehouse.kind;
                let token = format!("{organization}:{kind}:{day}:{}:{offset}", table.name());
                if let Err(error) = target.insert(table, &token, &rows).await {
                    return Ok(Err(error));
                }
                offset += BATCH;
            }
        }
        Ok(Ok(()))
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
