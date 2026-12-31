use async_trait::async_trait;
use uuid::Uuid;

use super::{CustomRoleRecord, Result};

/// Who calls, and what they may do. Expired sessions and tokens, disabled people and
/// blocked organizations do not exist here.
#[async_trait]
pub trait Accounts: Send + Sync {
    async fn token(&self, hash: &[u8]) -> Result<Option<TokenHolder>>;

    /// As `token`, for a token that is not presented: none when it is revoked or expired, or
    /// its organization is blocked.
    async fn token_by_id(&self, id: Uuid) -> Result<Option<TokenHolder>>;

    /// The organization is `wanted` or else the one that was chosen last, as long as the
    /// person belongs to it, or else another one of theirs.
    async fn session(&self, hash: &[u8], wanted: Option<&str>) -> Result<Option<SessionHolder>>;

    /// Those of the person, and of their directory groups. Always in the same order.
    async fn grants(&self, person: Uuid, organization: &str) -> Result<Vec<GrantRecord>>;
    /// The roles that the organization has defined.
    async fn custom_roles(&self, organization: &str) -> Result<Vec<CustomRoleRecord>>;

    /// Whether the person exists and may sign in. The tokens of others do not work.
    async fn person_active(&self, person: Uuid) -> Result<bool>;

    async fn projects_of(&self, organization: &str) -> Result<Vec<String>>;

    async fn end_session(&self, hash: &[u8]) -> Result<()>;

    /// Within the last `minutes`.
    async fn failed_sign_ins(&self, username: &str, minutes: i32) -> Result<i64>;

    async fn sign_in_failed(&self, username: &str) -> Result<()>;

    /// How many names had at least `failures` failed sign-ins within the last `minutes`.
    async fn locked_sign_ins(&self, minutes: i32, failures: i64) -> Result<i64>;

    /// The id and the hash of the password.
    async fn local_account(&self, username: &str) -> Result<Option<(Uuid, Option<String>)>>;

    /// The account has another id at the same provider from now on, unless one with the new id
    /// exists.
    async fn rename_identity(&self, provider: &str, from: &str, to: &str) -> Result<()>;

    /// Creates or updates the account. Returns its id, and whether it is disabled. The names of
    /// a provisioned one stay as they are.
    async fn save_identity(&self, identity: &NewIdentity<'_>) -> Result<(Uuid, bool)>;

    /// False when this sign-in with a provider was finished before.
    async fn finish_flow(&self, state_hash: &[u8]) -> Result<bool>;
}

#[derive(Debug, Clone)]
pub struct TokenHolder {
    pub id: Uuid,
    pub name: String,
    pub organization: String,
    /// `None` for one of a version that did not store it.
    pub owner: Option<String>,
    /// A list of permissions, `None` for all of the role.
    pub permissions: Option<serde_json::Value>,
    pub grant: GrantRecord,
}

#[derive(Debug, Clone)]
pub struct SessionHolder {
    pub id: Uuid,
    pub username: String,
    pub provider: String,
    /// `None` for somebody who belongs to none.
    pub organization: Option<String>,
}

#[derive(Debug, Clone)]
pub struct GrantRecord {
    pub role: String,
    pub project: Option<String>,
    pub environment: Option<String>,
}

pub struct NewIdentity<'a> {
    pub provider: &'a str,
    pub external_id: &'a str,
    pub username: &'a str,
    pub display_name: &'a str,
    pub groups: &'a [String],
}
