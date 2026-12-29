//! Applies the changes that were scheduled, when their time has come.

use std::sync::Arc;
use std::time::Duration;

use tracing::{info, warn};

use crate::api::scope;
use crate::auth::{self, OPERATOR, Role};
use crate::change::{Approval, AuditEntry, audit, execute, lock_project};
use crate::db::{Database, DueSchedule};
use crate::error::{Error, Result};
use crate::messages::Message;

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
        let organization = tx.owner_of(&project).await?.unwrap_or_else(|| OPERATOR.into());
        // Nobody changes roles or blocks until this is committed. Projects are locked first.
        tx.lock_organization(&organization).await?;
        // Blocked just now: it waits, like the others of this organization.
        if organization != OPERATOR && tx.organization(&organization).await?.blocked {
            tx.rollback().await?;
            return Ok(true);
        }
        let applied = async {
            require_author(&*self.db, &organization, &due).await?;
            execute(&mut *tx, &actor, &project, changes, approval).await
        };
        match applied.await {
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

/// Whoever scheduled a change still has the right to make it: a change does not outlast the
/// rights of its author.
async fn require_author(db: &dyn Database, organization: &str, due: &DueSchedule) -> Result<()> {
    let lost = || Error::Forbidden(Message::ScheduleAuthorLostRight);
    let author = match auth::author(db, organization, &due.author_id).await {
        // Removed, disabled, or the token is revoked or has expired.
        Err(Error::Unauthorized) => return Err(lost()),
        other => other?,
    };
    for change in &due.changes {
        let allowed = author.require(Role::Editor, Some(&due.project), scope(change));
        allowed.map_err(|_| lost())?;
    }
    Ok(())
}
