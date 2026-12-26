use async_trait::async_trait;
use uuid::Uuid;

use super::{Result, Timestamp};

/// Groups that the identity provider manages, over SCIM.
#[async_trait]
pub trait ProvisionedGroups: Send + Sync {
    async fn count_provisioned_groups(&self) -> Result<i64>;

    /// The oldest first, without the first `skip`.
    async fn provisioned_groups(&self, skip: i64, limit: i64) -> Result<Vec<ProvisionedGroup>>;

    /// In the order of their ids, those after this one.
    async fn provisioned_groups_after(&self, id: Uuid, limit: i64)
    -> Result<Vec<ProvisionedGroup>>;

    async fn find_provisioned_group(&self, key: GroupKey<'_>) -> Result<Option<ProvisionedGroup>>;

    /// Those that this provisioned user is in, in the order of their ids.
    async fn provisioned_groups_of(&self, user: Uuid) -> Result<Vec<ProvisionedGroup>>;

    async fn provisioned_members(&self, group: Uuid) -> Result<Vec<ProvisionedMember>>;
}

#[derive(Debug, Clone, Copy)]
pub enum GroupKey<'a> {
    Id(Uuid),
    /// In lower case.
    Name(&'a str),
    ExternalId(&'a str),
}

/// Changes of them. The lock of the operator's organization makes these wait for each other.
/// `apply_groups` has to follow for everybody who is in other groups than before.
#[async_trait]
pub trait GroupProvisioning: Send {
    async fn provisioned_group(&mut self, id: Uuid) -> Result<ProvisionedGroup>;

    /// Whether another group has one of these as its key, or as the key of its external id. It
    /// would get the same roles.
    async fn is_named(&mut self, names: &[&str], except: Uuid) -> Result<bool>;

    async fn insert_group(&mut self, group: &GroupToProvision<'_>) -> Result<()>;

    /// Also when only the members have changed.
    async fn update_group(&mut self, group: &GroupToProvision<'_>) -> Result<()>;

    async fn delete_group(&mut self, id: Uuid) -> Result<()>;

    async fn members_of(&mut self, group: Uuid) -> Result<Vec<Uuid>>;

    /// The same with their names, in the order of their ids.
    async fn named_members(&mut self, group: Uuid) -> Result<Vec<ProvisionedMember>>;

    /// Which of these are provisioned users.
    async fn known_users(&mut self, users: &[Uuid]) -> Result<Vec<ProvisionedMember>>;

    /// Users that are not in the group yet. From now on, only these groups count for them.
    async fn add_members(&mut self, group: Uuid, users: &[Uuid]) -> Result<()>;

    async fn remove_members(&mut self, group: Uuid, users: &[Uuid]) -> Result<()>;

    /// Gives their accounts the roles of their groups. Whoever was never in one keeps the
    /// groups of the token.
    async fn apply_groups(&mut self, users: &[Uuid]) -> Result<()>;
}

pub struct GroupToProvision<'a> {
    pub id: Uuid,
    pub display_name: &'a str,
    /// The name in lower case, which only one of them can have.
    pub key: &'a str,
    pub external_id: Option<&'a str>,
    /// The same in lower case.
    pub external_key: Option<&'a str>,
}

#[derive(Debug, Clone)]
pub struct ProvisionedGroup {
    pub id: Uuid,
    pub display_name: String,
    pub external_id: Option<String>,
    /// How many.
    pub members: i64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone)]
pub struct ProvisionedMember {
    pub id: Uuid,
    pub name: String,
}
