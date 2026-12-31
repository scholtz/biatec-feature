use std::collections::BTreeMap;

use async_trait::async_trait;
use serde::Serialize;
use serde_json::value::RawValue;
use uuid::Uuid;

use super::{
    DeliveryRecord, EnvironmentRecord, ExperimentRecord, FlagRecord, ProjectRecord, Result,
    RoleRecord, ScheduleRecord, SegmentRecord, Timestamp, WebhookRecord,
};

/// Lists for the management API. Secrets are in none of them.
#[async_trait]
pub trait Catalog: Send + Sync {
    async fn users(&self) -> Result<Vec<UserRecord>>;
    /// People with a role in the organization.
    async fn members(&self, organization: &str) -> Result<Vec<MemberRecord>>;
    async fn role_bindings(&self, organization: &str) -> Result<Vec<RoleBinding>>;
    async fn tokens(&self, organization: &str) -> Result<Vec<TokenRecord>>;
    /// Those that are still valid.
    async fn invitations(&self, organization: &str) -> Result<Vec<InvitationRecord>>;

    async fn webhooks(&self, organization: &str) -> Result<Vec<WebhookRecord>>;
    /// The newest messages to a webhook.
    async fn deliveries(&self, organization: &str, webhook: Uuid) -> Result<Vec<DeliveryRecord>>;

    async fn organizations_of(&self, person: Uuid) -> Result<Vec<Membership>>;
    async fn all_organizations(&self) -> Result<Vec<OrganizationSummary>>;

    async fn environments(&self, organization: &str) -> Result<Vec<EnvironmentSummary>>;
    /// Seen in the last day.
    async fn edges(&self) -> Result<Vec<EdgeRecord>>;
    async fn list_edge_keys(&self) -> Result<Vec<EdgeKeyRecord>>;
    /// Newest first. Ends early when the entries are large, but never without one.
    /// Who did what lately in all organizations, without the values, newest first: entries
    /// older than the one with the id `before`.
    async fn recent_activity(&self, before: Option<i64>, limit: i64) -> Result<Vec<Activity>>;

    async fn audit(&self, filter: &AuditFilter<'_>) -> Result<Vec<AuditRecord>>;

    async fn projects(&self, organization: &str) -> Result<Vec<ProjectSummary>>;
    async fn sdk_keys(&self, project: &str) -> Result<Vec<SdkKeyRecord>>;
    async fn flags(&self, project: &str) -> Result<Vec<FlagSummary>>;
    /// Of all flags, in the environments where they were configured.
    async fn flag_states(&self, project: &str) -> Result<Vec<FlagState>>;
    /// The last day on which each environment evaluated each flag of the project.
    async fn last_evaluations(&self, project: &str) -> Result<Vec<Evaluation>>;
    /// Of the last 30 days.
    async fn usage(&self, project: &str, flag: &str) -> Result<Vec<UsageRecord>>;
    async fn segments(&self, project: &str) -> Result<Vec<SegmentRecord>>;
    /// Segment, flag and environment of each use in a rule.
    async fn segment_uses(&self, project: &str) -> Result<Vec<(String, String, String)>>;
    /// All that are open, and as many others as fit into an answer.
    async fn change_requests(&self, project: &str) -> Result<Vec<ChangeRequestRecord>>;
    /// What waits, and the last ones that were done.
    async fn schedules(&self, project: &str) -> Result<Vec<ScheduleRecord>>;
    async fn experiments(&self, project: &str) -> Result<Vec<ExperimentSummary>>;
}

#[derive(Debug, Serialize)]
pub struct UserRecord {
    pub id: Uuid,
    pub provider: String,
    pub external_id: String,
    pub username: String,
    pub display_name: String,
    pub groups: Vec<String>,
    pub disabled: bool,
    pub created_at: Timestamp,
    pub last_login_at: Option<Timestamp>,
    pub last_organization: Option<String>,
    /// The identity provider manages the account with SCIM.
    pub provisioned: bool,
}

#[derive(Debug, Serialize)]
pub struct MemberRecord {
    pub id: Uuid,
    pub provider: String,
    pub username: String,
    pub display_name: String,
    pub disabled: bool,
}

#[derive(Debug, Serialize)]
pub struct RoleBinding {
    #[serde(flatten)]
    pub role: RoleRecord,
    /// With the provider. `None` for a group.
    pub username: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct TokenRecord {
    pub id: Uuid,
    pub name: String,
    pub hint: String,
    pub role: String,
    pub project: Option<String>,
    pub environment: Option<String>,
    pub organization: String,
    pub created_by: String,
    /// Those who may not manage all tokens see only their own.
    #[serde(skip)]
    pub owner: Option<String>,
    /// `None` for all of the role.
    pub permissions: Option<serde_json::Value>,
    pub created_at: Timestamp,
    pub expires_at: Option<Timestamp>,
}

#[derive(Debug, Serialize)]
pub struct InvitationRecord {
    pub id: Uuid,
    pub organization: String,
    pub role: String,
    pub project: Option<String>,
    pub created_by: String,
    pub created_at: Timestamp,
    pub expires_at: Timestamp,
}

#[derive(Debug, Serialize)]
pub struct Membership {
    pub key: String,
    pub name: String,
    pub approvals: bool,
}

#[derive(Debug, Serialize)]
pub struct OrganizationSummary {
    pub key: String,
    pub name: String,
    pub blocked: bool,
    pub created_at: Timestamp,
    /// With the provider.
    pub created_by: Option<String>,
    pub projects: i64,
}

#[derive(Debug, Serialize)]
pub struct EnvironmentSummary {
    #[serde(flatten)]
    pub environment: EnvironmentRecord,
    pub needs_approval: bool,
}

#[derive(Debug, Serialize)]
pub struct EdgeRecord {
    pub environment: String,
    pub instance_id: String,
    pub version: String,
    pub seen_at: Timestamp,
    pub last_error: String,
    /// By project.
    pub revisions: BTreeMap<String, u64>,
    pub online: bool,
}

#[derive(Debug, Serialize)]
pub struct EdgeKeyRecord {
    pub id: Uuid,
    pub environment: String,
    pub name: String,
    pub hint: String,
    pub created_by: String,
    pub created_at: Timestamp,
}

pub struct AuditFilter<'a> {
    pub organization: &'a str,
    pub project: Option<&'a str>,
    pub target: Option<&'a str>,
    pub environment: Option<&'a str>,
    /// Only entries of these environments, and those of none.
    pub within: Option<&'a [&'a str]>,
    /// Also who may do what: entries about roles, members, invitations and tokens.
    pub access: bool,
    /// Only entries that are older than the one with this id.
    pub before: Option<i64>,
    pub limit: i64,
}

#[derive(Debug, Serialize)]
pub struct Activity {
    pub id: i64,
    pub at: Timestamp,
    pub organization: String,
    pub actor: String,
    pub action: String,
    pub project: Option<String>,
    pub environment: Option<String>,
    pub target: String,
}

/// `before` and `after` stay as text: as values they need many times the memory.
#[derive(Debug, Serialize)]
pub struct AuditRecord {
    pub id: i64,
    pub at: Timestamp,
    pub actor: String,
    pub action: String,
    pub project: Option<String>,
    pub environment: Option<String>,
    pub target: String,
    pub before: Option<Box<RawValue>>,
    pub after: Option<Box<RawValue>>,
    pub organization: String,
}

#[derive(Debug, Serialize)]
pub struct ProjectSummary {
    #[serde(flatten)]
    pub project: ProjectRecord,
    pub flags: i64,
    pub open_change_requests: i64,
    pub running_experiments: i64,
}

#[derive(Debug, Serialize)]
pub struct SdkKeyRecord {
    pub id: Uuid,
    pub project: String,
    pub environment: String,
    pub kind: String,
    pub name: String,
    pub hint: String,
    pub created_by: String,
    pub created_at: Timestamp,
}

#[derive(Debug, Serialize)]
pub struct FlagSummary {
    #[serde(flatten)]
    pub flag: FlagRecord,
    /// A day, as in `2027-01-31`.
    pub last_evaluated: Option<String>,
}

#[derive(Debug)]
pub struct FlagState {
    pub flag: String,
    pub environment: String,
    pub enabled: Option<bool>,
    pub version: i64,
}

#[derive(Debug)]
pub struct Evaluation {
    pub flag: String,
    pub environment: String,
    /// As in `2027-01-31`.
    pub day: String,
}

#[derive(Debug, Serialize)]
pub struct UsageRecord {
    pub environment: String,
    pub variant: String,
    /// As in `2027-01-31`.
    pub day: String,
    pub count: i64,
}

/// `change` stays as text: as a value it needs many times the memory.
#[derive(Debug, Serialize)]
pub struct ChangeRequestRecord {
    pub id: Uuid,
    pub project: String,
    pub title: String,
    pub change: Box<RawValue>,
    pub status: String,
    pub author_id: String,
    /// The person behind the author, when it is a token.
    pub person: Option<String>,
    pub author: String,
    pub reviewer: Option<String>,
    pub comment: String,
    pub created_at: Timestamp,
    pub resolved_at: Option<Timestamp>,
    /// When it is to be applied after the approval.
    pub apply_at: Option<Timestamp>,
    pub series: Option<Uuid>,
}

#[derive(Debug, Serialize)]
pub struct ExperimentSummary {
    #[serde(flatten)]
    pub experiment: ExperimentRecord,
    pub units: i64,
}
