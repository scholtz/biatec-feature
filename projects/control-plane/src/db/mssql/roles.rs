use async_trait::async_trait;

use super::row::Json;
use super::statement::Text;
use super::{Session, sql};
use crate::db::{CustomRoleRecord, NewCustomRole, Result, RoleDefinitions};

#[async_trait]
impl RoleDefinitions for Session {
    async fn defined_roles(&mut self, organization: &str) -> Result<Vec<CustomRoleRecord>> {
        let rows = sql("select name, description, permissions, updated_by, updated_at
             from custom_roles where organization = @P1 order by name");
        rows.bind(organization).all(&mut self.db).await
    }

    async fn save_custom_role(&mut self, role: &NewCustomRole<'_>) -> Result<()> {
        // Two saves at the same moment: the lock of the key makes the second one an update.
        sql("merge custom_roles with (holdlock) as t
             using (select @P1 as organization, @P2 as name) as s
                 on t.organization = s.organization and t.name = s.name
             when matched then update set description = @P3, permissions = @P4,
                 updated_by = @P5, updated_at = sysutcdatetime()
             when not matched then insert (organization, name, description, permissions, updated_by)
                 values (@P1, @P2, @P3, @P4, @P5);")
        .bind(role.organization)
        .bind(role.name)
        .bind(Text(role.description))
        .bind(Json(role.permissions))
        .bind(Text(role.updated_by))
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    async fn delete_custom_role(&mut self, organization: &str, name: &str) -> Result<bool> {
        let deleted = sql("delete from custom_roles where organization = @P1 and name = @P2");
        Ok(deleted.bind(organization).bind(name).run(&mut self.db).await? == 1)
    }

    async fn count_custom_role_holders(&mut self, organization: &str, name: &str) -> Result<i64> {
        let count = sql("select count(*) from organization_roles
             where organization = @P1 and role = @P2");
        count.bind(organization).bind(&format!("c:{name}")).one(&mut self.db).await
    }
}
