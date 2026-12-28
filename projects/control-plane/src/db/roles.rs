use async_trait::async_trait;

use super::{Result, Timestamp};

/// The roles that an organization has defined from the permissions of the program. Somebody
/// who has one has the role `c:` and its name in `organization_roles`.
#[async_trait]
pub trait RoleDefinitions: Send {
    /// Also those that others change at the same moment, which the caller has locked.
    async fn defined_roles(&mut self, organization: &str) -> Result<Vec<CustomRoleRecord>>;

    /// Replaces the permissions of a role of the same name.
    async fn save_custom_role(&mut self, role: &NewCustomRole<'_>) -> Result<()>;

    /// False when there was none.
    async fn delete_custom_role(&mut self, organization: &str, name: &str) -> Result<bool>;

    /// How many people and groups have it.
    async fn count_custom_role_holders(&mut self, organization: &str, name: &str) -> Result<i64>;
}

pub struct NewCustomRole<'a> {
    pub organization: &'a str,
    pub name: &'a str,
    pub description: &'a str,
    /// A list of permissions.
    pub permissions: &'a serde_json::Value,
    /// For people to read.
    pub updated_by: &'a str,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct CustomRoleRecord {
    pub name: String,
    pub description: String,
    pub permissions: serde_json::Value,
    pub updated_by: String,
    pub updated_at: Timestamp,
}
