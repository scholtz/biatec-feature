//! What a role allows. Checks ask for a permission, so that a token can have fewer than its role,
//! and so that the right to manage people or tokens of one project can be given on its own.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize, Serializer};

use super::Role;

/// Reading needs only some role in the project, see `Principal::require_view`, and for what
/// belongs to one environment a role there, see `Principal::sees`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    /// Change flags, segments, experiments and schedules, and propose changes.
    FlagsWrite,
    /// Approve and reject what others proposed.
    ChangesApprove,
    /// Create, change and delete projects, and their SDK keys.
    ProjectManage,
    /// Give and take away roles, and invite people.
    MembersManage,
    /// See and revoke the tokens of others.
    TokensManage,
    /// Webhooks of the organization.
    WebhooksManage,
    /// The audit log of the organization.
    AuditRead,
    /// Name, approvals and deletion of the organization.
    OrganizationManage,
}

const ALL: [Permission; 8] = [
    Permission::FlagsWrite,
    Permission::ChangesApprove,
    Permission::ProjectManage,
    Permission::MembersManage,
    Permission::TokensManage,
    Permission::WebhooksManage,
    Permission::AuditRead,
    Permission::OrganizationManage,
];

impl Permission {
    const fn bit(self) -> u16 {
        1 << self as u16
    }

    /// For the message that tells what is missing.
    pub fn smallest_role(self) -> Role {
        match self {
            Self::FlagsWrite => Role::Editor,
            Self::ChangesApprove => Role::Approver,
            _ => Role::Admin,
        }
    }
}

/// A set of permissions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Permissions(u16);

impl Permissions {
    pub const NONE: Self = Self(0);

    pub fn of(list: &[Permission]) -> Self {
        Self(list.iter().fold(0, |bits, p| bits | p.bit()))
    }

    pub fn all() -> Self {
        Self::of(&ALL)
    }

    pub fn contains(self, permission: Permission) -> bool {
        self.0 & permission.bit() != 0
    }

    /// Whether every one of `other` is in this set.
    pub fn includes(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn intersect(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    /// The smallest role that has all of them, for the message that tells what is missing.
    pub fn smallest_role(self) -> Role {
        [Role::Viewer, Role::Editor, Role::Approver]
            .into_iter()
            .find(|role| role.permissions().includes(self))
            .unwrap_or(Role::Admin)
    }

    /// The largest role that has no permission beyond these. A version that does not know
    /// permissions gives only this.
    pub fn largest_role_within(self) -> Role {
        [Role::Admin, Role::Approver, Role::Editor]
            .into_iter()
            .find(|role| self.includes(role.permissions()))
            .unwrap_or(Role::Viewer)
    }

    pub fn iter(self) -> impl Iterator<Item = Permission> {
        ALL.into_iter().filter(move |p| self.contains(*p))
    }
}

impl From<Permission> for Permissions {
    fn from(permission: Permission) -> Self {
        Self::of(&[permission])
    }
}

impl Serialize for Permissions {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter())
    }
}

impl Role {
    /// Viewers have none: reading needs any role.
    pub fn permissions(self) -> Permissions {
        match self {
            Self::Viewer => Permissions::NONE,
            Self::Editor => Permissions::of(&[Permission::FlagsWrite]),
            Self::Approver => {
                Permissions::of(&[Permission::FlagsWrite, Permission::ChangesApprove])
            }
            Self::Admin => Permissions::all(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_include_those_below() {
        let roles = [Role::Viewer, Role::Editor, Role::Approver, Role::Admin];
        for pair in roles.windows(2) {
            assert!(pair[1].permissions().includes(pair[0].permissions()));
            assert_ne!(pair[1].permissions(), pair[0].permissions());
        }
        assert_eq!(Role::Admin.permissions().iter().count(), ALL.len());
    }

    #[test]
    fn sets() {
        let some = Permissions::of(&[Permission::AuditRead, Permission::TokensManage]);
        assert!(some.contains(Permission::AuditRead) && !some.contains(Permission::FlagsWrite));
        assert_eq!(some.intersect(Role::Editor.permissions()), Permissions::NONE);
        assert_eq!(serde_json::to_string(&some).unwrap(), r#"["tokens_manage","audit_read"]"#);
    }
}
