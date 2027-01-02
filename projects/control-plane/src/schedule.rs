//! Applies the changes that were scheduled, when their time has come.

use std::sync::Arc;
use std::time::Duration;

use tracing::{info, warn};
use uuid::Uuid;

use crate::api::scope;
use crate::auth::{self, OPERATOR, Role};
use crate::change::{Approval, AuditEntry, audit, execute, lock_project};
use crate::db::{Database, DueSchedule, NextDue, Transaction};
use crate::error::{Error, Result};
use crate::guard::{self, Gate};
use crate::messages::Message;

const IDLE: Duration = Duration::from_secs(10);
/// A change that is this late, in seconds, moves the later steps of its rollout by as much.
const LATE: i64 = 60;
/// The longest pause between two attempts, in seconds.
const LONGEST_PAUSE: i64 = 900;
/// With these pauses about a day.
const ATTEMPTS: i64 = 100;

pub struct Scheduler {
    pub db: Arc<dyn Database>,
}

/// What cannot work at another time. Anything else is tried again.
pub(crate) fn permanent(error: &Error) -> bool {
    !matches!(error, Error::Unavailable(_) | Error::Internal(_))
}

impl Scheduler {
    /// Safe to run on every replica. Never returns.
    pub async fn run(self: Arc<Self>) {
        // Looking at metrics can take long. Steps that watch them have a loop of their own, so
        // that nothing else waits behind them.
        tokio::join!(self.keep_applying(false), self.keep_applying(true));
    }

    async fn keep_applying(&self, guarded: bool) {
        loop {
            match self.apply_next(guarded).await {
                // There may be more.
                Ok(true) => continue,
                Ok(false) => {}
                Err(error) => warn!(?error, "scheduled changes have to wait"),
            }
            tokio::time::sleep(IDLE).await;
        }
    }

    /// Applies the next change that is due, marks it as failed, or holds it back to try it
    /// again. False when none is due.
    pub async fn apply_one(&self) -> Result<bool> {
        Ok(self.apply_next(false).await? || self.apply_next(true).await?)
    }

    async fn apply_next(&self, guarded: bool) -> Result<bool> {
        let mut tx = self.db.begin().await?;
        let Some(next) = tx.next_due(guarded).await? else {
            tx.rollback().await?;
            return Ok(false);
        };
        tx.rollback().await?;
        // One that can never run says so now, not when its metrics would allow it.
        if guarded && let Err(error) = self.authorized(&next).await {
            if permanent(&error) {
                self.fail(&next, &error.message().to_string()).await?;
            } else {
                self.retry_later(&next, &error, None).await?;
            }
            return Ok(true);
        }
        // A step that watches metrics runs only when they allow it. It is held back or paused
        // otherwise, so it is not the next one again.
        let window = match guard::gate(&*self.db, &next).await {
            Ok(Gate::Open) => None,
            Ok(Gate::Measured(window)) => Some(window),
            Ok(Gate::Closed) => return Ok(true),
            // It will not fit tomorrow either, as for a change that is refused.
            Err(error) if permanent(&error) => {
                self.fail(&next, &error.message().to_string()).await?;
                return Ok(true);
            }
            // Metrics that cannot be read let nothing go on.
            Err(error) => {
                self.retry_later(&next, &error, None).await?;
                return Ok(true);
            }
        };
        let tx = self.db.begin().await?;
        let mut refused = None;
        // The transaction ends with `apply`, also when it fails.
        let outcome = match self.apply(tx, &next, window).await {
            Err(error) if permanent(&error) => {
                let reason = error.message().to_string();
                // Also in the log: recording it may fail, and then only that fault is seen.
                info!(schedule = %next.id, project = %next.project, %reason, "cannot be applied");
                self.fail(&next, refused.insert(reason)).await
            }
            other => other,
        };
        // Others must not wait behind one that does not work for now, also when it is the
        // failure that cannot be recorded.
        if let Err(error) = outcome {
            self.retry_later(&next, &error, refused.as_deref()).await?;
        }
        Ok(true)
    }

    /// Whether the author of a step may still make it.
    async fn authorized(&self, next: &NextDue) -> Result<()> {
        let project = next.project.as_str();
        let mut tx = self.db.begin().await?;
        lock_project(&mut *tx, project).await?;
        if let Some(due) = tx.due_schedule(project, next.id).await? {
            let organization = tx.owner_of(project).await?.unwrap_or_else(|| OPERATOR.into());
            tx.lock_organization(&organization).await?;
            if organization == OPERATOR || !tx.organization(&organization).await?.blocked {
                require_author(&*self.db, &organization, &due).await?;
            }
        }
        Ok(tx.rollback().await?)
    }

    async fn apply(
        &self,
        mut tx: Box<dyn Transaction>,
        next: &NextDue,
        window: Option<Uuid>,
    ) -> Result<()> {
        let project = next.project.as_str();
        lock_project(&mut *tx, project).await?;
        // Another replica may have been first, or it was held back meanwhile.
        let Some(due) = tx.due_schedule(project, next.id).await? else {
            return tx.rollback().await.map_err(Into::into);
        };
        // It stays due, and is looked at again.
        if let Some(series) = next.series
            && !guard::still_open(&mut *tx, project, series, window).await?
        {
            return tx.rollback().await.map_err(Into::into);
        }
        let approval = if due.approved { Approval::Given } else { Approval::Missing };
        let actor = format!("{} (scheduled)", due.author);
        let organization = tx.owner_of(project).await?.unwrap_or_else(|| OPERATOR.into());
        // Nobody changes roles or blocks until this is committed. Projects are locked first.
        tx.lock_organization(&organization).await?;
        // Blocked just now: it waits, like the others of this organization.
        if organization != OPERATOR && tx.organization(&organization).await?.blocked {
            return tx.rollback().await.map_err(Into::into);
        }
        require_author(&*self.db, &organization, &due).await?;
        execute(&mut *tx, &actor, project, due.changes.clone(), approval).await?;
        let late = tx.lateness(due.id).await?;
        tx.settle_schedule(due.id, "applied", None).await?;
        let entry = AuditEntry {
            actor: &actor,
            action: "schedule.apply",
            project: Some(project),
            target: &due.title,
            ..Default::default()
        };
        audit(&mut *tx, entry).await?;
        keep_distance(&mut *tx, &due, &actor, late).await?;
        tx.commit().await?;
        info!(schedule = %due.id, %project, "scheduled change applied");
        Ok(())
    }

    async fn retry_later(
        &self,
        next: &NextDue,
        error: &Error,
        refused: Option<&str>,
    ) -> Result<()> {
        // Without the lock of the project: it may be that very lock that cannot be had.
        let mut tx = self.db.begin().await?;
        let attempts = tx.count_attempt(next.id).await?;
        if attempts > 0 {
            let pause = (5_i64 << attempts.min(8)).min(LONGEST_PAUSE);
            tx.hold_back(next.id, pause).await?;
        }
        // Also when it is given up: if that cannot be recorded, it stays out of the way.
        tx.commit().await?;
        // With `?`: the details of a fault are not in what `Display` says to people.
        if attempts > 0 {
            warn!(schedule = %next.id, project = %next.project, ?error, attempts,
                "scheduled change has to wait");
        } else {
            // It was settled or held back by another replica meanwhile.
            warn!(schedule = %next.id, project = %next.project, ?error, "applying failed");
        }
        if attempts >= ATTEMPTS {
            // The log of the server has why. What the database says is not for everybody.
            return self.fail(next, refused.unwrap_or("it could not be applied for a day")).await;
        }
        Ok(())
    }

    /// The change is not applied, and neither are the steps that follow it.
    async fn fail(&self, next: &NextDue, reason: &str) -> Result<()> {
        let mut tx = self.db.begin().await?;
        lock_project(&mut *tx, &next.project).await?;
        if tx.settle_schedule(next.id, "failed", Some(reason)).await? {
            if let Some(series) = next.series {
                tx.stop_series(series, next.id, "an earlier step of the rollout failed").await?;
            }
            let entry = AuditEntry {
                actor: &next.author,
                action: "schedule.fail",
                project: Some(&next.project),
                target: &next.title,
                after: Some(serde_json::json!({ "reason": reason })),
                ..Default::default()
            };
            audit(&mut *tx, entry).await?;
        }
        tx.commit().await?;
        warn!(schedule = %next.id, project = %next.project, %reason, "scheduled change failed");
        Ok(())
    }
}

/// A rollout that is late, after an outage or a late approval, keeps the time between its steps:
/// without it there would be no time to see what a step does before the next one.
async fn keep_distance(
    tx: &mut dyn Transaction,
    due: &DueSchedule,
    actor: &str,
    late: i64,
) -> Result<()> {
    let Some(series) = due.series else { return Ok(()) };
    if late <= LATE {
        return Ok(());
    }
    let steps = tx.delay_series(series, due.id, late).await?;
    if steps > 0 {
        let entry = AuditEntry {
            actor,
            action: "schedule.delay",
            project: Some(&due.project),
            target: &due.title,
            after: Some(serde_json::json!({ "seconds": late, "steps": steps })),
            ..Default::default()
        };
        audit(tx, entry).await?;
    }
    Ok(())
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
