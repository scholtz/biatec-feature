//! Roles that an organization defines from permissions. Somebody gets one like a built-in role,
//! with `custom_role` in `POST /role-bindings`. Nobody gives more than they hold, so a role
//! cannot be used to get beyond one's own rights, and neither can changing one.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::Body;
use crate::App;
use crate::auth::{OPERATOR, Permission, Permissions, Principal, permissions_of};
use crate::change::{AuditEntry, audit};
use crate::db::{CustomRoleRecord, NewCustomRole};
use crate::error::{Error, Result};
use crate::limits::{self, lock};
use crate::messages::Message;

/// Roles of one organization. Each one is looked up for every request of people who have it.
pub const MOST: usize = 20;
/// A name is part of the role of an assignment, which has 20 characters, after `c:`.
pub const LONGEST_NAME: usize = 18;

#[derive(Serialize)]
pub struct CustomRole {
    name: String,
    description: String,
    permissions: Permissions,
    updated_by: String,
    updated_at: crate::db::Timestamp,
}

impl TryFrom<CustomRoleRecord> for CustomRole {
    type Error = Error;

    fn try_from(record: CustomRoleRecord) -> Result<Self> {
        Ok(Self {
            permissions: permissions_of(record.permissions)?,
            name: record.name,
            description: record.description,
            updated_by: record.updated_by,
            updated_at: record.updated_at,
        })
    }
}

pub async fn list(State(app): State<App>, principal: Principal) -> Result<Json<Vec<CustomRole>>> {
    // Also those who manage only a project: they choose among the roles.
    let managing = principal.require_somewhere(Permission::MembersManage);
    managing.or_else(|_| principal.require_somewhere(Permission::OrganizationManage))?;
    let roles = app.db.custom_roles(&principal.organization).await?;
    Ok(Json(roles.into_iter().map(CustomRole::try_from).collect::<Result<_>>()?))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoleDefinition {
    /// What it is for, up to 300 characters.
    #[serde(default)]
    description: String,
    /// At least one. Reading needs no permission, as any role in a project lets people read it.
    permissions: Vec<Permission>,
    /// Only create: refused when there is a role with this name.
    #[serde(default)]
    new: bool,
    /// Only change: refused when the role no longer is like this, because somebody else has
    /// changed or deleted it in the meantime.
    replaces: Option<Previous>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Previous {
    description: String,
    permissions: Vec<Permission>,
}

/// The name has lowercase letters, digits and dashes, and starts with a letter.
fn valid(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && name.len() <= LONGEST_NAME
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

pub async fn save(
    State(app): State<App>,
    principal: Principal,
    Path(name): Path<String>,
    Body(body): Body<RoleDefinition>,
) -> Result<StatusCode> {
    principal.require_permission(Permission::OrganizationManage, None, None)?;
    if !valid(&name) || ["viewer", "editor", "approver", "admin"].contains(&name.as_str()) {
        return Err(Error::Invalid(Message::InvalidKey));
    }
    if body.permissions.is_empty() {
        let detail = "a role needs at least one permission".into();
        return Err(Error::Invalid(Message::InvalidBody { detail }));
    }
    if body.description.chars().count() > 300 {
        let detail = "the description has up to 300 characters".into();
        return Err(Error::Invalid(Message::InvalidBody { detail }));
    }
    let wanted = Permissions::of(&body.permissions);
    // Approving goes with proposing: that is how the built-in approver works.
    if wanted.contains(Permission::ChangesApprove) && !wanted.contains(Permission::FlagsWrite) {
        let detail = "changes_approve needs flags_write".into();
        return Err(Error::Invalid(Message::InvalidBody { detail }));
    }
    // What people with the role may do, nobody who changes it may lack.
    principal.require_to_give(wanted, None, None)?;
    let list = json!(wanted.iter().collect::<Vec<_>>());
    let mut tx = app.db.begin().await?;
    lock(&mut *tx, &principal.organization, None).await?;
    let known = tx.defined_roles(&principal.organization).await?;
    let before = known.iter().find(|role| role.name == name);
    let new = before.is_none();
    if body.new && !new {
        return Err(Error::Conflict(Message::AlreadyExists));
    }
    if let Some(replaces) = &body.replaces {
        let same = match before {
            Some(role) => {
                role.description == replaces.description
                    && permissions_of(role.permissions.clone())?
                        == Permissions::of(&replaces.permissions)
            }
            None => false,
        };
        if !same {
            return Err(Error::Conflict(Message::RoleChanged));
        }
    }
    let old = match before {
        Some(old) => permissions_of(old.permissions.clone())?,
        None => Permissions::NONE,
    };
    // Nobody takes permissions from others that they could not give, and what is given in
    // the role must still be held. Both are checked again with the lock.
    principal.require_to_give(old, None, None)?;
    let needed =
        Permissions::of(&[&body.permissions[..], &[Permission::OrganizationManage]].concat());
    principal.still_permitted(&mut *tx, needed, None, None).await?;
    principal.still_permitted(&mut *tx, old, None, None).await?;
    if new && principal.organization != OPERATOR && known.len() >= MOST {
        return Err(limits::reached(MOST as i64));
    }
    let role = NewCustomRole {
        organization: &principal.organization,
        name: &name,
        description: body.description.trim(),
        permissions: &list,
        updated_by: &principal.name,
    };
    tx.save_custom_role(&role).await?;
    let entry = AuditEntry {
        organization: Some(&principal.organization),
        actor: &principal.name,
        action: "custom_role.save",
        target: &name,
        before: before.map(
            |role| json!({ "description": role.description, "permissions": role.permissions }),
        ),
        after: Some(json!({ "description": body.description.trim(), "permissions": list })),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete(
    State(app): State<App>,
    principal: Principal,
    Path(name): Path<String>,
) -> Result<StatusCode> {
    principal.require_permission(Permission::OrganizationManage, None, None)?;
    let mut tx = app.db.begin().await?;
    // Nobody gets the role while it is deleted.
    lock(&mut *tx, &principal.organization, None).await?;
    principal.still_permitted(&mut *tx, Permission::OrganizationManage, None, None).await?;
    let before = tx.defined_roles(&principal.organization).await?;
    let before = before.into_iter().find(|role| role.name == name);
    if let Some(role) = &before {
        // As for changing it: nobody deletes what they could not give.
        let given = permissions_of(role.permissions.clone())?;
        principal.require_to_give(given, None, None)?;
        principal.still_permitted(&mut *tx, given, None, None).await?;
    }
    let holders = tx.count_custom_role_holders(&principal.organization, &name).await?;
    if holders > 0 {
        let count = holders.to_string().into();
        return Err(Error::Conflict(Message::RoleInUse { count }));
    }
    if !tx.delete_custom_role(&principal.organization, &name).await? {
        return Err(Error::NotFound(Message::ItemNotFound));
    }
    let entry = AuditEntry {
        organization: Some(&principal.organization),
        actor: &principal.name,
        action: "custom_role.delete",
        target: &name,
        before: before.map(
            |role| json!({ "description": role.description, "permissions": role.permissions }),
        ),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::valid;

    #[test]
    fn names_are_short_and_plain() {
        for name in ["billing", "a", "token-admin", "release-manager-1", "r2"] {
            assert!(valid(name), "{name}");
        }
        for name in ["", "1a", "-a", "Billing", "a b", "a:b", "a_b", "ä", "release-manager-12345"]
        {
            assert!(!valid(name), "{name}");
        }
    }
}
