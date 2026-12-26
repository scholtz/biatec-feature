use async_trait::async_trait;
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use super::{Result, Timestamp};

/// Accounts for OpenID Connect that the identity provider manages, over SCIM.
#[async_trait]
pub trait Provisioned: Send + Sync {
    async fn count_provisioned_users(&self) -> Result<i64>;

    /// The oldest first, without the first `skip`.
    async fn provisioned_users(&self, skip: i64, limit: i64) -> Result<Vec<ProvisionedUser>>;

    /// In the order of their ids, those after this one.
    async fn provisioned_users_after(&self, id: Uuid, limit: i64) -> Result<Vec<ProvisionedUser>>;

    async fn find_provisioned_user(&self, key: UserKey<'_>) -> Result<Option<ProvisionedUser>>;
}

#[derive(Debug, Clone, Copy)]
pub enum UserKey<'a> {
    Id(Uuid),
    /// In lower case.
    Name(&'a str),
    ExternalId(&'a str),
}

/// Changes of them. The lock of the operator's organization makes these wait for each other.
#[async_trait]
pub trait Provisioning: Send {
    /// `Error::NotFound` when it does not exist, or is not provisioned.
    async fn provisioned_user(&mut self, id: Uuid) -> Result<ProvisionedUser>;

    /// The account that signs in with this identity. It cannot change until the end.
    async fn identity(&mut self, external_id: &str) -> Result<Option<KnownIdentity>>;

    /// Those with a session, although the id that they are known by does not start like this.
    async fn signed_in_without(&mut self, start: &str) -> Result<Vec<Uuid>>;

    /// An account that nobody has signed in to.
    async fn insert_identity(&mut self, user: &UserToProvision<'_>) -> Result<()>;

    /// The account is provisioned from now on. `update_provisioned` has to follow for one
    /// that existed before.
    async fn insert_provisioned(&mut self, user: &UserToProvision<'_>) -> Result<()>;

    /// Also when `person` is another account than before.
    async fn update_provisioned(&mut self, user: &UserToProvision<'_>) -> Result<()>;

    /// Nobody can sign in to the account any more, and it has another id, and no groups.
    /// When only the groups of SCIM count for it, this is so for the successor too.
    async fn retire_identity(
        &mut self,
        person: Uuid,
        external_id: &str,
        successor: Uuid,
    ) -> Result<()>;

    /// The account stays, for the audit log and its roles, but it is in no group any more.
    async fn delete_provisioned(&mut self, id: Uuid) -> Result<()>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnownIdentity {
    pub person: Uuid,
    pub disabled: bool,
    /// The id for the identity provider.
    pub provisioned: Option<Uuid>,
}

pub struct UserToProvision<'a> {
    pub id: Uuid,
    /// The id of the account.
    pub person: Uuid,
    pub external_id: &'a str,
    pub user_name: &'a str,
    /// The name in lower case, which only one of them can have.
    pub key: &'a str,
    pub display_name: &'a str,
    pub disabled: bool,
    /// As the identity provider sent them.
    pub attributes: &'a Value,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProvisionedUser {
    pub id: Uuid,
    /// The id of the account.
    pub person: Uuid,
    pub external_id: String,
    pub disabled: bool,
    pub attributes: Value,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
