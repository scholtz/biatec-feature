use async_trait::async_trait;
use serde::Serialize;
use uuid::Uuid;

use super::{GrantRecord, Result, RoleDefinitions, Timestamp};

/// Roles, API tokens and invitations.
#[async_trait]
pub trait Access: RoleDefinitions + Send {
    /// `principal` is a person or a token, see `auth::Principal`. An administrator of only
    /// `project` or only `environment` counts too when these are given. Nobody is one in a
    /// blocked organization.
    async fn is_administrator(
        &mut self,
        principal: &str,
        organization: &str,
        project: Option<&str>,
        environment: Option<&str>,
    ) -> Result<bool>;
    /// Whether the person themselves has a role, without directory groups.
    async fn is_member(&mut self, organization: &str, person: Uuid) -> Result<bool>;
    /// The roles that the person has themselves, also from directory groups. Empty for somebody who
    /// does not exist or cannot sign in.
    async fn active_grants(&mut self, person: Uuid, organization: &str)
    -> Result<Vec<GrantRecord>>;
    /// The tokens that the person has created in the organization.
    async fn count_tokens_of(&mut self, organization: &str, owner: &str) -> Result<i64>;
    /// Those of the whole organization.
    async fn count_administrators(&mut self, organization: &str) -> Result<i64>;

    /// `Error::Unique` when somebody has given the same role before.
    async fn insert_role(&mut self, role: &NewRole<'_>) -> Result<RoleRecord>;
    /// Does nothing when somebody has given the same role before.
    async fn ensure_role(&mut self, role: &NewRole<'_>) -> Result<()>;
    /// Locks it. `Error::NotFound` when it does not exist.
    async fn role(&mut self, organization: &str, id: Uuid) -> Result<RoleRecord>;
    async fn delete_role(&mut self, id: Uuid) -> Result<()>;

    async fn insert_token(&mut self, token: &NewToken<'_>) -> Result<()>;
    /// Whether it still works: not revoked, not expired, and its organization not blocked.
    /// Locks nothing.
    async fn token_is_live(&mut self, organization: &str, id: Uuid) -> Result<bool>;

    /// Locks it. `Error::NotFound` when it does not exist.
    async fn token(&mut self, organization: &str, id: Uuid) -> Result<StoredToken>;
    async fn delete_token(&mut self, id: Uuid) -> Result<()>;

    async fn insert_invitation(&mut self, invitation: &NewInvitation<'_>) -> Result<()>;
    /// Locks it. `None` when it does not exist or has expired.
    async fn open_invitation(&mut self, hash: &[u8]) -> Result<Option<OpenInvitation>>;
    /// The organization and the project of an invitation. Without a lock, as those of its
    /// organization come first.
    async fn invited_to(&mut self, hash: &[u8]) -> Result<Option<(String, Option<String>)>>;
    /// Its role and the project that it is limited to. Locks it. `Error::NotFound` when it does not exist.
    async fn invitation_scope(
        &mut self,
        organization: &str,
        id: Uuid,
    ) -> Result<(String, Option<String>)>;
    async fn delete_invitation(&mut self, organization: &str, id: Uuid) -> Result<()>;
}

/// For either a person or a directory group.
pub struct NewRole<'a> {
    pub organization: &'a str,
    pub user_id: Option<Uuid>,
    pub group_name: Option<&'a str>,
    pub role: &'a str,
    pub project: Option<&'a str>,
    pub environment: Option<&'a str>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RoleRecord {
    pub id: Uuid,
    pub user_id: Option<Uuid>,
    pub group_name: Option<String>,
    pub role: String,
    pub project: Option<String>,
    pub environment: Option<String>,
    pub organization: String,
    pub created_at: Timestamp,
}

pub struct NewToken<'a> {
    pub id: Uuid,
    pub organization: &'a str,
    pub name: &'a str,
    pub hash: &'a [u8],
    pub hint: &'a str,
    pub role: &'a str,
    pub project: Option<&'a str>,
    pub environment: Option<&'a str>,
    /// For people to read.
    pub created_by: &'a str,
    /// The person behind it, see `auth::Principal`.
    pub owner: Option<&'a str>,
    /// `None` for one that does not expire.
    pub expires_in_days: Option<i32>,
    /// A list of permissions, `None` for all of the role.
    pub permissions: Option<&'a serde_json::Value>,
}

#[derive(Debug)]
pub struct StoredToken {
    /// The person behind it, `None` for one of a version that did not store it.
    pub owner: Option<String>,
    pub name: String,
    pub project: Option<String>,
    pub environment: Option<String>,
}

pub struct NewInvitation<'a> {
    pub id: Uuid,
    pub organization: &'a str,
    pub hash: &'a [u8],
    pub role: &'a str,
    pub project: Option<&'a str>,
    /// For people to read.
    pub created_by: &'a str,
    /// The principal, who has to be an administrator also when it is used.
    pub creator: &'a str,
}

#[derive(Debug, Clone)]
pub struct OpenInvitation {
    pub id: Uuid,
    pub creator: String,
    pub organization: String,
    pub role: String,
    pub project: Option<String>,
}
