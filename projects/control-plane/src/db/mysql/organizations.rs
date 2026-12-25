use async_trait::async_trait;
use uuid::Uuid;

use super::Session;
use crate::db::{OrganizationRecord, Organizations, Result};

#[async_trait]
impl Organizations for Session {
    async fn insert_organization(
        &mut self,
        key: &str,
        name: &str,
        approvals: bool,
        creator: Uuid,
    ) -> Result<()> {
        sqlx::query(
            "insert into organizations (`key`, name, approvals, created_by) values (?, ?, ?, ?)",
        )
        .bind(key)
        .bind(name)
        .bind(approvals)
        .bind(creator)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn organization(&mut self, key: &str) -> Result<OrganizationRecord> {
        let row = sqlx::query_as(
            "select `key`, name, approvals, blocked, created_at from organizations where `key` = ?",
        );
        Ok(row.bind(key).fetch_one(&mut *self.0).await?)
    }

    async fn update_organization(
        &mut self,
        key: &str,
        name: Option<&str>,
        approvals: Option<bool>,
    ) -> Result<()> {
        sqlx::query(
            "update organizations set name = coalesce(?, name),
                 approvals = coalesce(?, approvals)
             where `key` = ?",
        )
        .bind(name)
        .bind(approvals)
        .bind(key)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn set_blocked(&mut self, key: &str, blocked: bool) -> Result<bool> {
        let changed = sqlx::query("update organizations set blocked = ? where `key` = ?");
        let changed = changed.bind(blocked).bind(key).execute(&mut *self.0).await?;
        Ok(changed.rows_affected() == 1)
    }

    async fn delete_organization(&mut self, key: &str) -> Result<()> {
        for query in [
            "insert into erasures (project) select `key` from projects where organization = ?",
            "insert into erasures (experiment)
             select e.id from experiments e join projects p on p.`key` = e.project
             where p.organization = ?",
            "delete from organizations where `key` = ?",
            // A trigger refuses to delete audit entries without this.
            "insert into erasing (organization) values (?)",
            "delete from audit where organization = ?",
            "delete from erasing where organization = ?",
        ] {
            sqlx::query(query).bind(key).execute(&mut *self.0).await?;
        }
        Ok(())
    }

    async fn belongs_to(&mut self, person: Uuid, organization: &str) -> Result<bool> {
        let answer = sqlx::query_scalar(
            "select exists (select 1 from memberships where person = ? and organization = ?)",
        );
        Ok(answer.bind(person).bind(organization).fetch_one(&mut *self.0).await?)
    }

    async fn has_blocked_organization(&mut self, person: Uuid) -> Result<bool> {
        let answer = sqlx::query_scalar(
            "select exists (select 1 from organizations o where blocked and (created_by = ?
                 or exists (select 1 from organization_roles r where r.organization = o.`key`
                     and r.user_id = ? and r.role = 'admin' and r.project is null)))",
        );
        Ok(answer.bind(person).bind(person).fetch_one(&mut *self.0).await?)
    }

    async fn enter_organization(&mut self, session_hash: &[u8], organization: &str) -> Result<()> {
        // The person before the session, as when an account is disabled.
        for query in [
            "update users set last_organization = ?
             where id = (select user_id from sessions where hash = ?)",
            "update sessions set organization = ? where hash = ?",
        ] {
            sqlx::query(query).bind(organization).bind(session_hash).execute(&mut *self.0).await?;
        }
        Ok(())
    }
}
