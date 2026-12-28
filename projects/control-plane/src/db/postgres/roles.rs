use async_trait::async_trait;

use super::Session;
use crate::db::{CustomRoleRecord, NewCustomRole, Result, RoleDefinitions};

#[async_trait]
impl RoleDefinitions for Session {
    async fn defined_roles(&mut self, organization: &str) -> Result<Vec<CustomRoleRecord>> {
        let rows = sqlx::query_as(
            "select name, description, permissions, updated_by, updated_at from custom_roles
             where organization = $1 order by name",
        );
        Ok(rows.bind(organization).fetch_all(&mut *self.0).await?)
    }

    async fn save_custom_role(&mut self, role: &NewCustomRole<'_>) -> Result<()> {
        sqlx::query(
            "insert into custom_roles (organization, name, description, permissions, updated_by)
             values ($1, $2, $3, $4, $5)
             on conflict (organization, name) do update
             set description = $3, permissions = $4, updated_by = $5, updated_at = now()",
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
        let deleted = sqlx::query("delete from custom_roles where organization = $1 and name = $2");
        Ok(deleted.bind(organization).bind(name).execute(&mut *self.0).await?.rows_affected() == 1)
    }

    async fn count_custom_role_holders(&mut self, organization: &str, name: &str) -> Result<i64> {
        let count = sqlx::query_scalar(
            "select count(*) from organization_roles where organization = $1 and role = $2",
        );
        Ok(count.bind(organization).bind(format!("c:{name}")).fetch_one(&mut *self.0).await?)
    }
}
