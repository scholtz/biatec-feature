//! Storage of the control plane.
//!
//! The rest of the control plane knows only the interfaces here. Each one has a single
//! purpose, so that a part gets no more than it needs, and a test can replace it. The
//! engines implement them in modules of their own, with all of their statements.
//!
//! Rules such as limits and approvals do not belong here: they have to be the same with
//! every engine.

mod access;
mod accounts;
mod alerts;
mod billing;
mod catalog;
mod driver;
mod error;
mod experiments;
mod feedback;
mod flags;
mod git_sources;
mod groups;
mod housekeeping;
mod installation;
mod keys;
mod mail;
mod metering;
mod monitoring;
mod mssql;
mod mysql;
mod organizations;
mod people;
mod postgres;
mod projects;
mod provisioning;
mod publishing;
mod quotas;
mod records;
mod requests;
mod roles;
mod schedules;
mod snapshots;
mod telemetry;
mod timestamp;
mod warehouses;
mod webhooks;

use std::sync::Arc;

pub use access::{
    Access, NewInvitation, NewRole, NewToken, OpenInvitation, RoleRecord, StoredToken,
};
pub use accounts::{Accounts, GrantRecord, NewIdentity, SessionHolder, TokenHolder};
pub use alerts::{AlertChanges, AlertRecord, Alerts, Creator, NewAlert};
use async_trait::async_trait;
pub use billing::{
    AccountRecord, Billing, BillingChanges, Counted, DayRequests, InvoiceRecord, NewInvoice, Stop,
};
pub use catalog::{
    Activity, AuditFilter, AuditRecord, Catalog, ChangeRequestRecord, EdgeKeyRecord, EdgeRecord,
    EnvironmentSummary, Evaluation, ExperimentSummary, FlagState, FlagSummary, InvitationRecord,
    MemberRecord, Membership, OrganizationSummary, ProjectSummary, RoleBinding, SdkKeyRecord,
    TokenRecord, UsageRecord, UserRecord,
};
pub use driver::TALKATIVE;
pub use error::{Error, Result};
pub use experiments::{
    ExperimentPlan, ExperimentRecord, ExperimentState, Experiments, ExposureRow, GuardWindow,
    NewGuard, Results, VariantTotals,
};
pub use feedback::{Feedback, FeedbackChanges, FeedbackRecord, NewFeedback};
pub use flags::{FlagRecord, Flags, SegmentRecord, StoredConfig};
pub use git_sources::{
    GitSourceApplied, GitSourceChanges, GitSourceRecord, GitSourceSettings, GitSources,
};
pub use groups::{
    GroupKey, GroupProvisioning, GroupToProvision, ProvisionedGroup, ProvisionedGroups,
    ProvisionedMember,
};
pub use housekeeping::{Housekeeping, Outdated};
pub use installation::{EnvironmentRecord, Environments, NewEnvironment};
pub use keys::{KeyRecord, Keys, NewEdgeKey, NewSdkKey};
pub use mail::{MailTemplates, NewTemplate, TemplateChanges, TemplateRecord};
pub use metering::{DayCount, Metering};
pub use monitoring::{Connections, EdgeCount, Monitoring};
pub use organizations::{OrganizationRecord, Organizations};
pub use people::{NewSession, NewUser, People, Person};
pub use projects::{NewProject, ProjectRecord, Projects};
pub use provisioning::{
    KnownIdentity, Provisioned, ProvisionedUser, Provisioning, UserKey, UserToProvision,
};
pub use publishing::{
    ActiveConfig, ActiveFlag, ActiveKey, LastSnapshot, NewSnapshot, ProjectEnvironment, Publishing,
    RunningRecord,
};
pub use quotas::{AuditLog, Locks, Quotas, Task};
pub use requests::{ChangeRequests, NewRequest, OpenRequest};
pub use roles::{CustomRoleRecord, NewCustomRole, RoleDefinitions};
pub use schedules::{DueSchedule, NewSchedule, NextDue, ScheduleRecord, Schedules, Waiting};
pub use snapshots::{Changes, Published, Snapshots, StoredSnapshot};
pub use telemetry::{
    EdgeStatus, NewExposure, NewMetric, NewRequests, NewUsage, Report, RunningExperiment, Telemetry,
};
pub use timestamp::Timestamp;
pub use warehouses::{
    ExportedEvaluation, ExportedEvent, ExportedExposure, WarehouseChanges, WarehouseRecord,
    WarehouseSettings, Warehouses,
};
pub use webhooks::{
    Attempt, Claim, DeliveryRecord, NewDelivery, NewWebhook, Outbox, Subscribers, Subscription,
    Terms, WebhookRecord, WebhookSettings, Webhooks,
};

/// Everything together, for the start of the program and for parts that change things.
/// Methods that are called here directly are transactions of their own.
#[async_trait]
pub trait Database:
    Accounts
    + Alerts
    + Billing
    + Catalog
    + Feedback
    + GitSources
    + Housekeeping
    + MailTemplates
    + Metering
    + Monitoring
    + Outbox
    + Provisioned
    + ProvisionedGroups
    + Snapshots
    + Telemetry
    + Warehouses
{
    /// Brings the schema to the state that this version needs. It only adds things, so
    /// that the previous version still works and a rollback is possible.
    async fn migrate(&self) -> Result<()>;

    async fn begin(&self) -> Result<Box<dyn Transaction>>;
}

/// Changes that take effect together. Without `commit`, nothing of them stays.
#[async_trait]
pub trait UnitOfWork: Send {
    async fn commit(self: Box<Self>) -> Result<()>;
    async fn rollback(self: Box<Self>) -> Result<()>;
}

/// A transaction of the management API.
#[async_trait]
pub trait Transaction:
    UnitOfWork
    + Access
    + AlertChanges
    + AuditLog
    + BillingChanges
    + ChangeRequests
    + Environments
    + Experiments
    + FeedbackChanges
    + Flags
    + GitSourceChanges
    + GroupProvisioning
    + Keys
    + Organizations
    + People
    + TemplateChanges
    + Projects
    + Provisioning
    + Publishing
    + Results
    + Schedules
    + WarehouseChanges
    + Webhooks
{
    /// `undo` returns to this point. A later call replaces it.
    async fn savepoint(&mut self) -> Result<()>;
    async fn undo(&mut self) -> Result<()>;
}

/// The only place that knows which engines there are.
pub async fn connect(url: &str, connections: u32) -> Result<Arc<dyn Database>> {
    match url.split_once("://").map(|(scheme, _)| scheme) {
        Some("postgres" | "postgresql") => {
            Ok(Arc::new(postgres::Postgres::connect(url, connections).await?))
        }
        Some("mysql") => Ok(Arc::new(mysql::MySql::connect(url, connections).await?)),
        Some("mssql") => Ok(Arc::new(mssql::SqlServer::connect(url, connections).await?)),
        // Without the URL, which has a password.
        _ => Err(Error::Other(
            "the database URL starts with postgres://, mysql:// or mssql://".into(),
        )),
    }
}
