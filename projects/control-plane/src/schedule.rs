//! Applies the changes that were scheduled, when their time has come.

use std::sync::Arc;
use std::time::Duration;

use tracing::{info, warn};

use crate::change::{Approval, AuditEntry, audit, execute, lock_project};
use crate::db::{Database, DueSchedule};
use crate::error::{Error, Result};

const IDLE: Duration = Duration::from_secs(10);

pub struct Scheduler {
    pub db: Arc<dyn Database>,
}

/// What cannot work at another time. Anything else is tried again.
fn permanent(error: &Error) -> bool {
    !matches!(error, Error::Unavailable(_) | Error::Internal(_))
}

impl Scheduler {
    /// Safe to run on every replica. Never returns.
    pub async fn run(self: Arc<Self>) {
        loop {
            match self.apply_one().await {
                // There may be more.
                Ok(true) => continue,
                Ok(false) => {}
                Err(error) => warn!(%error, "scheduled changes have to wait"),
            }
            tokio::time::sleep(IDLE).await;
        }
    }

    /// Applies the next change that is due, or marks it as failed. False when none is due.
    pub async fn apply_one(&self) -> Result<bool> {
        let mut tx = self.db.begin().await?;
        let Some(project) = tx.due_project().await? else {
            tx.rollback().await?;
            return Ok(false);
        };
        lock_project(&mut *tx, &project).await?;
        // Another replica may have been first.
        let Some(due) = tx.due_schedule(&project).await? else {
            tx.rollback().await?;
            return Ok(true);
        };
        let approval = if due.approved { Approval::Given } else { Approval::Missing };
        let actor = format!("{} (scheduled)", due.author);
        let changes = due.changes.clone();
        match execute(&mut *tx, &actor, &project, changes, approval).await {
            Ok(()) => {
                tx.settle_schedule(due.id, "applied", None).await?;
                let entry = AuditEntry {
                    actor: &actor,
                    action: "schedule.apply",
                    project: Some(&project),
                    target: &due.title,
                    ..Default::default()
                };
                audit(&mut *tx, entry).await?;
                tx.commit().await?;
                info!(schedule = %due.id, %project, "scheduled change applied");
            }
            Err(error) if permanent(&error) => {
                tx.rollback().await?;
                self.fail(&due, &error).await?;
            }
            Err(error) => {
                tx.rollback().await?;
                return Err(error);
            }
        }
        Ok(true)
    }

    /// The change is not applied, and neither are the steps that follow it.
    async fn fail(&self, due: &DueSchedule, error: &Error) -> Result<()> {
        let mut tx = self.db.begin().await?;
        lock_project(&mut *tx, &due.project).await?;
        let reason = error.message().to_string();
        if tx.settle_schedule(due.id, "failed", Some(&reason)).await? {
            if let Some(series) = due.series {
                tx.stop_series(series, due.id, "an earlier step of the rollout failed").await?;
            }
            let entry = AuditEntry {
                actor: &due.author,
                action: "schedule.fail",
                project: Some(&due.project),
                target: &due.title,
                after: Some(serde_json::json!({ "reason": reason })),
                ..Default::default()
            };
            audit(&mut *tx, entry).await?;
        }
        tx.commit().await?;
        warn!(schedule = %due.id, project = %due.project, %reason, "scheduled change failed");
        Ok(())
    }
}
