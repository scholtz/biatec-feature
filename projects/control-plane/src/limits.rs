//! What one organization may use. The operator's own one has no limits.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use serde_json::Value;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;
use uuid::Uuid;

use crate::auth::OPERATOR;
use crate::db::{Locks, Quotas};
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
/// Creations of organizations by one person in a calendar month, deleted ones included.
pub const ORGANIZATIONS_PER_MONTH: i64 = 5;

/// Requests that one organization can have in progress in a replica. Each one
/// can hold a connection to the database, and all organizations share those.
const PARALLEL_REQUESTS: usize = 4;
/// Results of experiments that all organizations together can have calculated in a
/// replica, and each one of them only one. They can take much longer than anything
/// else.
static RESULTS: Semaphore = Semaphore::const_new(4);
/// Time for the results of one experiment.
pub const RESULTS_TIME: Duration = Duration::from_secs(20);
/// Time to wait for one of the common places.
const RESULTS_WAIT: Duration = Duration::from_secs(5);

/// The last results of an organization, for those that waited meanwhile.
#[derive(Debug)]
struct Results {
    experiment: String,
    at: Instant,
    value: Value,
}

type Slot = tokio::sync::Mutex<Option<Results>>;

/// Lets the requests of an organization wait for each other, before they take
/// anything that others need.
#[derive(Debug, Default)]
pub struct Turns {
    requests: Mutex<HashMap<String, Weak<Semaphore>>>,
    results: Mutex<HashMap<String, Weak<Slot>>>,
}

/// What the organization has, or something new when nobody uses it any more.
fn shared<T>(
    all: &Mutex<HashMap<String, Weak<T>>>,
    organization: &str,
    new: impl FnOnce() -> T,
) -> Arc<T> {
    let mut all = all.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(used) = all.get(organization).and_then(Weak::upgrade) {
        return used;
    }
    all.retain(|_, one| one.strong_count() > 0);
    let one = Arc::new(new());
    all.insert(organization.to_owned(), Arc::downgrade(&one));
    one
}

impl Turns {
    fn slot(&self, organization: &str) -> Arc<Slot> {
        shared(&self.results, organization, Slot::default)
    }

    /// The request is in progress until the permit is dropped.
    async fn wait(&self, organization: &str) -> Result<OwnedSemaphorePermit> {
        let turns = shared(&self.requests, organization, || Semaphore::new(PARALLEL_REQUESTS));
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
        let permit = Mutex::new(Some(turns.wait(organization).await?));
        Ok(Arc::new(Self { turns, organization: organization.to_owned(), permit }))
    }

    /// Others go first while this request waits for its sender.
    pub fn leave(&self) {
        self.set(None);
    }

    pub async fn again(&self) -> Result<()> {
        self.set(Some(self.turns.wait(&self.organization).await?));
        Ok(())
    }

    /// Gives up the place among the ordinary requests, so that results never hold up
    /// a change, and calculates the ones of an experiment. An organization gets one
    /// calculation at a time, and those that wait for the same results share it.
    pub async fn results(
        &self,
        experiment: String,
        work: impl Future<Output = Result<Value>> + Send + 'static,
    ) -> Result<Value> {
        self.leave();
        let arrived = Instant::now();
        let slot = self.turns.slot(&self.organization);
        let busy = || Error::Unavailable("too many results at once".into());
        // Longer than others need: they wait for a common place, and calculate.
        let own = tokio::time::timeout(RESULTS_TIME + RESULTS_WAIT * 2, slot.lock_owned()).await;
        let mut own = own.map_err(|_| busy())?;
        if let Some(last) = own.as_ref()
            && last.experiment == experiment
            && last.at >= arrived
        {
            return Ok(last.value.clone());
        }
        let shared = tokio::time::timeout(RESULTS_WAIT, RESULTS.acquire()).await;
        let shared = shared.map_err(|_| busy())?.map_err(|_| busy())?;
        // The database goes on with a query when the caller leaves, so the places
        // have to be held until it is done.
        let work = tokio::spawn(async move {
            let _shared = shared;
            let value = work.await?;
            *own = Some(Results { experiment, at: Instant::now(), value: value.clone() });
            Ok(value)
        });
        work.await.map_err(|e| Error::Internal(e.to_string()))?
    }

    fn set(&self, permit: Option<OwnedSemaphorePermit>) {
        *self.permit.lock().unwrap_or_else(PoisonError::into_inner) = permit;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    // In an organization
    Projects,
    Members,
    Tokens,
    Invitations,
    Webhooks,
    // In a project
    Flags,
    Segments,
    SdkKeys,
    Experiments,
    ChangeRequests,
    /// Changes that wait for their time, the steps of a rollout each count.
    Schedules,
    /// With the ones that turn something off, which are not refused before.
    UrgentChangeRequests,
}

impl Limit {
    pub fn max(self) -> i64 {
        match self {
            Self::Projects | Self::Webhooks => 5,
            Self::Tokens | Self::SdkKeys | Self::Experiments => 20,
            Self::Members | Self::Invitations => 25,
            Self::Segments | Self::ChangeRequests => 50,
            Self::Flags | Self::UrgentChangeRequests | Self::Schedules => 200,
        }
    }
}

pub async fn is_limited(tx: &mut dyn Quotas, project: &str) -> Result<bool> {
    let owner = tx.owner_of(project).await?;
    Ok(owner.is_some_and(|owner| owner != OPERATOR))
}

pub fn reached(limit: i64) -> Error {
    Error::Conflict(Message::LimitReached { limit: limit.to_string().into() })
}

/// Call this after adding something. An error rolls the addition back.
/// The project has to be locked.
pub async fn in_project(tx: &mut dyn Quotas, project: &str, limit: Limit) -> Result<()> {
    if is_limited(tx, project).await? { count(tx, project, limit).await } else { Ok(()) }
}

/// Call this first when changing what belongs to an organization, for the order in
/// which all transactions take their locks.
pub async fn lock(tx: &mut dyn Locks, organization: &str, project: Option<&str>) -> Result<()> {
    if let Some(project) = project {
        tx.keep_project(project).await?;
    }
    Ok(tx.lock_organization(organization).await?)
}

/// Which limit the next entry in the audit log counts for. Only urgent ones can
/// use what is reserved for them, when the ordinary limit is reached.
pub async fn quota(
    tx: &mut dyn Quotas,
    organization: &str,
    urgent: bool,
) -> Result<Option<&'static str>> {
    if organization == OPERATOR {
        return Ok(None);
    }
    let stored = tx.audit_bytes(organization, CHANGES_PER_DAY + URGENT_PER_DAY).await?;
    // The second half is only for urgent ones.
    let bytes = AUDIT_BYTES_PER_DAY * if urgent { 2 } else { 1 };
    if stored > bytes {
        let limit = format!("{} MiB", bytes >> 20).into();
        return Err(Error::Conflict(Message::DailyLimitReached { limit }));
    }
    for (quota, limit) in [("change", CHANGES_PER_DAY), ("urgent", URGENT_PER_DAY)] {
        if !tx.has_entries(organization, quota, limit).await? {
            return Ok(Some(quota));
        }
        if !urgent {
            break;
        }
    }
    let limit = CHANGES_PER_DAY.to_string().into();
    Err(Error::Conflict(Message::DailyLimitReached { limit }))
}

/// Messages that an organization may send in a day, so that nobody uses the service to send
/// mail to others. The installation of the operator has no limit.
pub const MAILS_PER_DAY: i64 = 20;

pub const MAIL_QUOTA: &str = "mail";

/// Call this before sending a message, and put its entry in the audit log with the quota `mail`.
pub async fn mail(tx: &mut dyn Quotas, organization: &str) -> Result<()> {
    if organization == OPERATOR || !tx.has_entries(organization, MAIL_QUOTA, MAILS_PER_DAY).await? {
        return Ok(());
    }
    let limit = MAILS_PER_DAY.to_string().into();
    Err(Error::Conflict(Message::DailyLimitReached { limit }))
}

/// Call this after adding something. An error rolls the addition back.
pub async fn in_organization(tx: &mut dyn Quotas, organization: &str, limit: Limit) -> Result<()> {
    if organization == OPERATOR {
        return Ok(());
    }
    // Others that add at the same moment wait here, and then count this one.
    tx.lock_organization(organization).await?;
    count(tx, organization, limit).await
}

async fn count(tx: &mut dyn Quotas, owner: &str, limit: Limit) -> Result<()> {
    let count = tx.count(limit, owner).await?;
    if count > limit.max() { Err(reached(limit.max())) } else { Ok(()) }
}

/// Counts a creation. Deleting an organization does not take it back, so that nobody can
/// get the free requests of a month again and again.
pub async fn creation(tx: &mut dyn Quotas, person: Uuid, month: &str) -> Result<()> {
    if tx.add_organization_creation(person, month).await? <= ORGANIZATIONS_PER_MONTH {
        return Ok(());
    }
    let limit = ORGANIZATIONS_PER_MONTH.to_string().into();
    Err(Error::Conflict(Message::MonthlyOrganizationsReached { limit }))
}

/// Organizations that this person has created, including a new one.
pub async fn of_person(tx: &mut dyn Quotas, person: Uuid) -> Result<()> {
    tx.lock_person(person).await?;
    let count = tx.count_organizations_created_by(person).await?;
    if count > ORGANIZATIONS { Err(reached(ORGANIZATIONS)) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;

    use super::*;
    use crate::db::{Result as Stored, Task};

    /// An organization with these numbers.
    #[derive(Default)]
    struct Numbers {
        count: i64,
        bytes: i64,
        changes: i64,
        urgent: i64,
        locked: bool,
    }

    #[async_trait]
    impl Locks for Numbers {
        async fn lock_project(&mut self, _: &str) -> Stored<bool> {
            unreachable!()
        }
        async fn lock_projects_of(&mut self, _: &str) -> Stored<Vec<String>> {
            unreachable!()
        }
        async fn keep_project(&mut self, _: &str) -> Stored<()> {
            assert!(!self.locked, "projects come before the organization");
            Ok(())
        }
        async fn claim_project(&mut self, _: &str) -> Stored<bool> {
            unreachable!()
        }
        async fn claim_projects_of(&mut self, _: &str) -> Stored<()> {
            unreachable!()
        }
        async fn lock_organization(&mut self, _: &str) -> Stored<()> {
            self.locked = true;
            Ok(())
        }
        async fn lock_person(&mut self, _: Uuid) -> Stored<()> {
            self.locked = true;
            Ok(())
        }
        async fn lock_task(&mut self, _: Task) -> Stored<()> {
            unreachable!()
        }
    }

    #[async_trait]
    impl Quotas for Numbers {
        async fn owner_of(&mut self, project: &str) -> Stored<Option<String>> {
            Ok(project.split_once('.').map(|(owner, _)| owner.into()).or(Some(OPERATOR.into())))
        }
        async fn count(&mut self, _: Limit, _: &str) -> Stored<i64> {
            Ok(self.count)
        }
        async fn count_organizations(&mut self) -> Stored<i64> {
            unreachable!()
        }
        async fn add_organization_creation(&mut self, _: Uuid, _: &str) -> Stored<i64> {
            unreachable!()
        }
        async fn count_organizations_created_by(&mut self, _: Uuid) -> Stored<i64> {
            assert!(self.locked, "two requests at once would not count each other");
            Ok(self.count)
        }
        async fn audit_bytes(&mut self, _: &str, _: i64) -> Stored<i64> {
            Ok(self.bytes)
        }
        async fn has_entries(&mut self, _: &str, quota: &str, entries: i64) -> Stored<bool> {
            Ok(entries <= if quota == "urgent" { self.urgent } else { self.changes })
        }
    }

    #[tokio::test]
    async fn the_last_allowed_one_fits() {
        let mut full = Numbers { count: Limit::Flags.max(), ..Default::default() };
        in_project(&mut full, "acme.web", Limit::Flags).await.unwrap();
        full.count += 1;
        assert!(in_project(&mut full, "acme.web", Limit::Flags).await.is_err());
        in_project(&mut full, "shop", Limit::Flags).await.unwrap();
        in_organization(&mut full, OPERATOR, Limit::Tokens).await.unwrap();
        assert!(!full.locked);
        assert!(in_organization(&mut full, "acme", Limit::Tokens).await.is_err() && full.locked);
        for (count, fits) in [(ORGANIZATIONS, true), (ORGANIZATIONS + 1, false)] {
            let mut numbers = Numbers { count, ..Default::default() };
            assert_eq!(of_person(&mut numbers, Uuid::nil()).await.is_ok(), fits);
        }
        lock(&mut Numbers::default(), "acme", Some("acme.web")).await.unwrap();
    }

    #[tokio::test]
    async fn urgent_changes_have_places_of_their_own() {
        let day = |changes, urgent, bytes| Numbers { changes, urgent, bytes, ..Default::default() };
        let (all, more) = (CHANGES_PER_DAY, URGENT_PER_DAY);
        for (mut day, ordinary, urgent) in [
            (day(0, 0, 0), Some("change"), Some("change")),
            (day(all - 1, 0, AUDIT_BYTES_PER_DAY), Some("change"), Some("change")),
            (day(all, 0, 0), None, Some("urgent")),
            (day(all, more, 0), None, None),
            (day(0, 0, AUDIT_BYTES_PER_DAY + 1), None, Some("change")),
            (day(0, 0, AUDIT_BYTES_PER_DAY * 2 + 1), None, None),
        ] {
            assert_eq!(quota(&mut day, "acme", false).await.ok().flatten(), ordinary);
            assert_eq!(quota(&mut day, "acme", true).await.ok().flatten(), urgent);
            assert_eq!(quota(&mut day, OPERATOR, false).await.unwrap(), None);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_organization_waits_only_for_itself() {
        let turns = Turns::default();
        let mut busy = vec![];
        for _ in 0..PARALLEL_REQUESTS {
            busy.push(turns.wait("acme").await.unwrap());
        }
        assert!(turns.wait("acme").await.is_err());
        let _ = turns.wait("other").await.unwrap();
        busy.pop();
        let _ = turns.wait("acme").await.unwrap();
        busy.clear();
        let _ = turns.wait("new").await.unwrap();
        assert_eq!(turns.requests.lock().unwrap().len(), 1, "forgets those without requests");
    }

    #[tokio::test(start_paused = true)]
    async fn waiting_requests_share_the_results() {
        let turns = Arc::new(Turns::default());
        let calculated = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let ask = |experiment: &'static str| {
            let (turns, calculated) = (turns.clone(), calculated.clone());
            tokio::spawn(async move {
                let turn = Turn::new(turns, "acme").await?;
                let work = async move {
                    tokio::time::sleep(RESULTS_TIME).await;
                    Ok((calculated.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1).into())
                };
                turn.results(experiment.into(), work).await
            })
        };
        let asked: Vec<_> = (0..20).map(|_| ask("a")).collect();
        for answer in asked {
            assert_eq!(answer.await.unwrap().unwrap(), 1);
        }
        let (other, later) = (ask("b"), ask("a"));
        assert_eq!(other.await.unwrap().unwrap(), 2);
        assert_eq!(later.await.unwrap().unwrap(), 3, "nobody gets old results");
    }
}
