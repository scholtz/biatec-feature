use async_trait::async_trait;

use super::Session;
use crate::db::{CustomRoleRecord, NewCustomRole, Result, RoleDefinitions};

#[async_trait]
impl RoleDefinitions for Session {
    async fn defined_roles(&mut self, organization: &str) -> Result<Vec<CustomRoleRecord>> {
        let rows = sqlx::query_as(
            "select name, description, permissions, updated_by, updated_at from custom_roles
             where organization = ? order by name",
        );
        Ok(rows.bind(organization).fetch_all(&mut *self.0).await?)
    }

    async fn save_custom_role(&mut self, role: &NewCustomRole<'_>) -> Result<()> {
        sqlx::query(
            "insert into custom_roles (organization, name, description, permissions, updated_by)
             values (?, ?, ?, ?, ?)
             on duplicate key update description = values(description),
                 permissions = values(permissions), updated_by = values(updated_by),
                 updated_at = now(6)",
        )
        .bind(role.organization)
        .bind(role.name)
        .bind(role.description)
        .bind(role.permissions)
        .bind(role.updated_by)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn delete_custom_role(&mut self, organization: &str, name: &str) -> Result<bool> {
        let deleted = sqlx::query("delete from custom_roles where organization = ? and name = ?");
        Ok(deleted.bind(organization).bind(name).execute(&mut *self.0).await?.rows_affected() == 1)
    }

    async fn count_custom_role_holders(&mut self, organization: &str, name: &str) -> Result<i64> {
        let count = sqlx::query_scalar(
            "select count(*) from organization_roles where organization = ? and role = ?",
        );
        Ok(count.bind(organization).bind(format!("c:{name}")).fetch_one(&mut *self.0).await?)
    }
}
