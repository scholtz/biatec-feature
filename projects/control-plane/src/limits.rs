//! What one organization may use. The operator's own one has no limits.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use sqlx::PgConnection;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, SemaphorePermit};

use crate::auth::OPERATOR;
use crate::error::{Error, Result};
use crate::messages::Message;

/// Compiled flags of one project and environment.
pub const SNAPSHOT_BYTES: usize = 256 * 1024;
/// Memory for the rules of one snapshot, in which segments are copied to every
/// place that uses them.
pub const EXPANDED_BYTES: usize = 1024 * 1024;
/// One request. Bounds every text and every entry of the audit log.
pub const BODY_BYTES: usize = 128 * 1024;
/// Configuration of a flag in one environment. An import can write out more than
/// it had, but every request that changes the flag has to send all of it.
pub const CONFIG_BYTES: usize = BODY_BYTES - 8 * 1024;
/// Changes in 24 hours, so that the audit log cannot grow without an end.
pub const CHANGES_PER_DAY: i64 = 1000;
/// On top of that, for proposals to turn something off.
pub const URGENT_PER_DAY: i64 = 200;
/// Stored exposures and metrics of one project in a day. More are dropped.
pub const EVENTS_PER_DAY: i64 = 20_000;
/// Metrics of one experiment. Each one is a query over all of its events.
pub const METRICS: usize = 20;
/// Audit entries of an organization in a day.
const AUDIT_BYTES_PER_DAY: i64 = 10 * 1024 * 1024;
/// Organizations that one person may create.
pub const ORGANIZATIONS: i64 = 3;

/// Requests that one organization can have in progress in a replica. Each one
/// can hold a connection to the database, and all organizations share those.
const PARALLEL_REQUESTS: usize = 4;
/// Results of experiments that all organizations together can have calculated in a
/// replica, and each one of them only one. They can take much longer than anything
/// else.
static RESULTS: Semaphore = Semaphore::const_new(4);
/// Time for the results of one experiment.
pub const RESULTS_TIME: Duration = Duration::from_secs(30);

/// Lets the requests of an organization wait for each other, before they take
/// anything that others need.
#[derive(Debug, Default)]
pub struct Turns(Mutex<HashMap<String, Weak<Semaphore>>>);

impl Turns {
    /// The request is in progress until the permit is dropped.
    async fn wait(&self, organization: &str, places: usize) -> Result<OwnedSemaphorePermit> {
        let turns = {
            let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            match all.get(organization).and_then(Weak::upgrade) {
                Some(turns) => turns,
                None => {
                    all.retain(|_, turns| turns.strong_count() > 0);
                    let turns = Arc::new(Semaphore::new(places));
                    all.insert(organization.to_owned(), Arc::downgrade(&turns));
                    turns
                }
            }
        };
        let busy = || Error::Unavailable(format!("too many requests of {organization} at once"));
        let permit = tokio::time::timeout(Duration::from_secs(20), turns.acquire_owned()).await;
        permit.map_err(|_| busy())?.map_err(|_| busy())
    }
}

/// The place of one request among those of its organization.
#[derive(Debug)]
pub struct Turn {
    turns: Arc<Turns>,
    organization: String,
    permit: Mutex<Option<OwnedSemaphorePermit>>,
}

impl Turn {
    pub async fn new(turns: Arc<Turns>, organization: &str) -> Result<Arc<Self>> {
        let permit = Mutex::new(Some(turns.wait(organization, PARALLEL_REQUESTS).await?));
        Ok(Arc::new(Self { turns, organization: organization.to_owned(), permit }))
    }

    /// Others go first while this request waits for its sender.
    pub fn leave(&self) {
        self.set(None);
    }

    pub async fn again(&self) -> Result<()> {
        self.set(Some(self.turns.wait(&self.organization, PARALLEL_REQUESTS).await?));
        Ok(())
    }

    /// Gives up the place among the ordinary requests for one that is only for
    /// results, so that they never hold up a change.
    pub async fn for_results(&self) -> Result<(OwnedSemaphorePermit, SemaphorePermit<'static>)> {
        self.leave();
        let own = self.turns.wait(&format!("{} results", self.organization), 1).await?;
        let busy = || Error::Unavailable("too many results at once".into());
        let shared = tokio::time::timeout(Duration::from_secs(20), RESULTS.acquire()).await;
        Ok((own, shared.map_err(|_| busy())?.map_err(|_| busy())?))
    }

    fn set(&self, permit: Option<OwnedSemaphorePermit>) {
        *self.permit.lock().unwrap_or_else(PoisonError::into_inner) = permit;
    }
}

#[derive(Clone, Copy)]
pub enum Limit {
    // In an organization
    Projects,
    Members,
    Tokens,
    Invitations,
    // In a project
    Flags,
    Segments,
    SdkKeys,
    Experiments,
    ChangeRequests,
}

impl Limit {
    pub fn max(self) -> i64 {
        self.rule().0
    }

    fn rule(self) -> (i64, &'static str) {
        match self {
            Self::Projects => (5, "select count(*) from projects where organization = $1"),
            Self::Members => (
                25,
                "select count(distinct user_id) from organization_roles where organization = $1",
            ),
            Self::Tokens => {
                (20, "select count(*) from organization_tokens where organization = $1")
            }
            Self::Invitations => (
                25,
                "select count(*) from invitations where organization = $1 and expires_at > now()",
            ),
            Self::Flags => (200, "select count(*) from flags where project = $1"),
            Self::Segments => (50, "select count(*) from segments where project = $1"),
            Self::SdkKeys => (20, "select count(*) from sdk_keys where project = $1"),
            Self::Experiments => (20, "select count(*) from experiments where project = $1"),
            Self::ChangeRequests => {
                (50, "select count(*) from change_requests where project = $1 and status = 'open'")
            }
        }
    }
}

pub async fn is_limited(tx: &mut PgConnection, project: &str) -> Result<bool> {
    let owner: Option<String> =
        sqlx::query_scalar("select organization from projects where key = $1")
            .bind(project)
            .fetch_optional(tx)
            .await?;
    Ok(owner.is_some_and(|owner| owner != OPERATOR))
}

pub fn reached(limit: i64) -> Error {
    Error::Conflict(Message::LimitReached { limit: limit.to_string().into() })
}

/// Call this after adding something. An error rolls the addition back.
/// The project has to be locked.
pub async fn in_project(tx: &mut PgConnection, project: &str, limit: Limit) -> Result<()> {
    if is_limited(tx, project).await? { count(tx, project, limit).await } else { Ok(()) }
}

/// Every row that belongs to an organization holds a share lock on it since its
/// insert. `for update` would wait for the one of another writer, who waits for
/// ours; this mode does not conflict with it.
pub async fn lock_organization(tx: &mut PgConnection, organization: &str) -> Result<()> {
    sqlx::query("select 1 from organizations where key = $1 for no key update")
        .bind(organization)
        .execute(tx)
        .await?;
    Ok(())
}

/// Call this first when changing what belongs to an organization. All
/// transactions take their locks in this order, so that they cannot wait for each
/// other in a circle: projects by key, the organization, everything else.
pub async fn lock(tx: &mut PgConnection, organization: &str, project: Option<&str>) -> Result<()> {
    if let Some(project) = project {
        sqlx::query("select 1 from projects where key = $1 for key share")
            .bind(project)
            .execute(&mut *tx)
            .await?;
    }
    lock_organization(tx, organization).await
}

/// Which limit the next entry in the audit log counts for. Only urgent ones can
/// use what is reserved for them, when the ordinary limit is reached.
pub async fn quota(
    tx: &mut PgConnection,
    organization: &str,
    urgent: bool,
) -> Result<Option<&'static str>> {
    if organization == OPERATOR {
        return Ok(None);
    }
    if !urgent {
        let stored: i64 = sqlx::query_scalar(
            "select coalesce(sum(coalesce(pg_column_size(before), 0)
                 + coalesce(pg_column_size(after), 0)), 0)::bigint
             from (select * from audit where organization = $1 order by id desc limit $2) a
             where at > now() - interval '1 day'",
        )
        .bind(organization)
        .bind(CHANGES_PER_DAY + URGENT_PER_DAY)
        .fetch_one(&mut *tx)
        .await?;
        if stored > AUDIT_BYTES_PER_DAY {
            let limit = format!("{} MiB", AUDIT_BYTES_PER_DAY >> 20).into();
            return Err(Error::Conflict(Message::DailyLimitReached { limit }));
        }
    }
    for (quota, limit) in [("change", CHANGES_PER_DAY), ("urgent", URGENT_PER_DAY)] {
        let reached: Option<bool> = sqlx::query_scalar(
            "select at > now() - interval '1 day' from audit
             where organization = $1 and quota = $2 order by id desc offset $3 limit 1",
        )
        .bind(organization)
        .bind(quota)
        .bind(limit - 1)
        .fetch_optional(&mut *tx)
        .await?;
        if reached != Some(true) {
            return Ok(Some(quota));
        }
        if !urgent {
            break;
        }
    }
    let limit = CHANGES_PER_DAY.to_string().into();
    Err(Error::Conflict(Message::DailyLimitReached { limit }))
}

/// Call this after adding something. An error rolls the addition back.
pub async fn in_organization(
    tx: &mut PgConnection,
    organization: &str,
    limit: Limit,
) -> Result<()> {
    if organization == OPERATOR {
        return Ok(());
    }
    // Others that add at the same moment wait here, and then count this one.
    lock_organization(tx, organization).await?;
    count(tx, organization, limit).await
}

async fn count(tx: &mut PgConnection, owner: &str, limit: Limit) -> Result<()> {
    let (max, query) = limit.rule();
    let count: i64 = sqlx::query_scalar(query).bind(owner).fetch_one(tx).await?;
    if count > max { Err(reached(max)) } else { Ok(()) }
}

/// Organizations that this person has created, including a new one.
pub async fn of_person(tx: &mut PgConnection, user: uuid::Uuid) -> Result<()> {
    sqlx::query("select 1 from users where id = $1 for no key update")
        .bind(user)
        .execute(&mut *tx)
        .await?;
    let count: i64 = sqlx::query_scalar("select count(*) from organizations where created_by = $1")
        .bind(user)
        .fetch_one(tx)
        .await?;
    if count > ORGANIZATIONS { Err(reached(ORGANIZATIONS)) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn an_organization_waits_only_for_itself() {
        let turns = Turns::default();
        let mut busy = vec![];
        for _ in 0..PARALLEL_REQUESTS {
            busy.push(turns.wait("acme", PARALLEL_REQUESTS).await.unwrap());
        }
        assert!(turns.wait("acme", PARALLEL_REQUESTS).await.is_err());
        let _ = turns.wait("other", PARALLEL_REQUESTS).await.unwrap();
        busy.pop();
        let _ = turns.wait("acme", PARALLEL_REQUESTS).await.unwrap();
        busy.clear();
        let _ = turns.wait("new", PARALLEL_REQUESTS).await.unwrap();
        assert_eq!(turns.0.lock().unwrap().len(), 1, "forgets those without requests");
    }
}
