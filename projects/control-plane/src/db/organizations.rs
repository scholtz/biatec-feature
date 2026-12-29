use async_trait::async_trait;
use serde::Serialize;
use uuid::Uuid;

use super::{Result, Timestamp};

#[async_trait]
pub trait Organizations: Send {
    /// Who created it, if that account is still there.
    async fn organization_creator(&mut self, key: &str) -> Result<Option<Uuid>>;

    async fn insert_organization(
        &mut self,
        key: &str,
        name: &str,
        approvals: bool,
        creator: Uuid,
    ) -> Result<()>;
    /// `Error::NotFound` when it does not exist.
    async fn organization(&mut self, key: &str) -> Result<OrganizationRecord>;
    /// `None` leaves a value as it is.
    async fn update_organization(
        &mut self,
        key: &str,
        name: Option<&str>,
        approvals: Option<bool>,
    ) -> Result<()>;
    /// False when it does not exist.
    async fn set_blocked(&mut self, key: &str, blocked: bool) -> Result<bool>;
    /// With everything in it, also its audit log, which nothing else can delete.
    async fn delete_organization(&mut self, key: &str) -> Result<()>;

    /// Whether the person has any role there, also through a directory group. Never in a
    /// blocked organization.
    async fn belongs_to(&mut self, person: Uuid, organization: &str) -> Result<bool>;
    /// Whether the person has created or administers an organization that is blocked.
    async fn has_blocked_organization(&mut self, person: Uuid) -> Result<bool>;
    /// The next requests of this session, and later ones of the person, act there.
    async fn enter_organization(&mut self, session_hash: &[u8], organization: &str) -> Result<()>;
}

#[derive(Debug, Clone, Serialize)]
pub struct OrganizationRecord {
    pub key: String,
    pub name: String,
    pub approvals: bool,
    pub blocked: bool,
    pub created_at: Timestamp,
}
