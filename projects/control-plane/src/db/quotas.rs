use async_trait::async_trait;
use uuid::Uuid;

use super::{Result, Subscribers};
use crate::change::AuditEntry;
use crate::limits::Limit;

/// Locks that last until the end of the transaction. All transactions take them in this
/// order, so that they cannot wait for each other in a circle: projects by key, the
/// organization, everything else.
#[async_trait]
pub trait Locks: Send {
    /// One writer at a time. Rows that refer to the project, such as events of its
    /// experiments, can still be added meanwhile. False when it does not exist.
    async fn lock_project(&mut self, project: &str) -> Result<bool>;

    /// The same for all projects of an organization. Returns their keys in order.
    async fn lock_projects_of(&mut self, organization: &str) -> Result<Vec<String>>;

    /// Nobody can delete the project, but others can change it.
    async fn keep_project(&mut self, project: &str) -> Result<()>;

    /// Before deleting the project: nobody else can use it in any way. False when it does
    /// not exist.
    async fn claim_project(&mut self, project: &str) -> Result<bool>;

    async fn claim_projects_of(&mut self, organization: &str) -> Result<()>;

    /// Also held by whoever has only added something to the organization, but these do not
    /// wait for each other.
    async fn lock_organization(&mut self, organization: &str) -> Result<()>;

    async fn lock_person(&mut self, person: Uuid) -> Result<()>;

    /// Only one transaction in the installation does this at a time.
    async fn lock_task(&mut self, task: Task) -> Result<()>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Task {
    /// The first start.
    Setup,
    /// Creating organizations, which count each other.
    CreateOrganization,
    /// Issuing invoices, whose numbers have no gaps.
    Invoicing,
    /// Raising alerts, so that each is told once.
    Alerts,
}

/// Numbers that limits are compared with.
#[async_trait]
pub trait Quotas: Locks {
    /// The organization of a project.
    async fn owner_of(&mut self, project: &str) -> Result<Option<String>>;

    /// What this limit counts, in an organization or a project.
    async fn count(&mut self, what: Limit, owner: &str) -> Result<i64>;

    async fn count_organizations(&mut self) -> Result<i64>;

    async fn count_organizations_created_by(&mut self, person: Uuid) -> Result<i64>;
    /// Counts one more creation by the person in the month, and returns how many there are.
    /// The caller holds [`Task::CreateOrganization`].
    async fn add_organization_creation(&mut self, person: Uuid, month: &str) -> Result<i64>;

    /// Size of the audit entries of the last 24 hours, among the newest `entries`.
    async fn audit_bytes(&mut self, organization: &str, entries: i64) -> Result<i64>;

    /// Whether the last 24 hours have at least this many entries that count for `quota`.
    async fn has_entries(&mut self, organization: &str, quota: &str, entries: i64) -> Result<bool>;
}

#[async_trait]
pub trait AuditLog: Quotas + Subscribers {
    /// `quota` is what the entry counts for.
    async fn append(
        &mut self,
        organization: &str,
        entry: AuditEntry<'_>,
        quota: Option<&str>,
    ) -> Result<()>;
}
