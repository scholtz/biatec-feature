use async_trait::async_trait;
use uuid::Uuid;

use super::Session;
use crate::db::{OrganizationRecord, Organizations, Result};

#[async_trait]
impl Organizations for Session {
    async fn organization_creator(&mut self, key: &str) -> Result<Option<Uuid>> {
        let row = sqlx::query_scalar("select created_by from organizations where key = $1");
        Ok(row.bind(key).fetch_one(&mut *self.0).await?)
    }

    async fn insert_organization(
        &mut self,
        key: &str,
        name: &str,
        approvals: bool,
        creator: Uuid,
    ) -> Result<()> {
        sqlx::query(
            "insert into organizations (key, name, approvals, created_by) values ($1, $2, $3, $4)",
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
            "select key, name, approvals, blocked, created_at from organizations where key = $1",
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
            "update organizations set name = coalesce($2, name),
                 approvals = coalesce($3, approvals)
             where key = $1",
        )
        .bind(key)
        .bind(name)
        .bind(approvals)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn set_blocked(&mut self, key: &str, blocked: bool) -> Result<bool> {
        let changed = sqlx::query("update organizations set blocked = $2 where key = $1");
        let changed = changed.bind(key).bind(blocked).execute(&mut *self.0).await?;
        Ok(changed.rows_affected() == 1)
    }

    async fn delete_organization(&mut self, key: &str) -> Result<()> {
        // A trigger refuses to delete audit entries without this.
        sqlx::query("set local biatec.erase = 'on'").execute(&mut *self.0).await?;
        for query in [
            // A sign-in locks the person and then their organization. Deleting it first would
            // do that the other way round.
            "update users set last_organization = null where last_organization = $1",
            "update sessions set organization = null where organization = $1",
            // A webhook is locked before its deliveries.
            "select 1 from webhooks where organization = $1 order by id for update",
            "delete from webhook_deliveries
             where webhook in (select id from webhooks where organization = $1)",
            "delete from organizations where key = $1",
            "delete from audit where organization = $1",
        ] {
            sqlx::query(query).bind(key).execute(&mut *self.0).await?;
        }
        Ok(())
    }

    async fn belongs_to(&mut self, person: Uuid, organization: &str) -> Result<bool> {
        let answer = sqlx::query_scalar("select $2 in (select organization_of($1))");
        Ok(answer.bind(person).bind(organization).fetch_one(&mut *self.0).await?)
    }

    async fn has_blocked_organization(&mut self, person: Uuid) -> Result<bool> {
        let answer = sqlx::query_scalar(
            "select exists (select 1 from organizations o where blocked and (created_by = $1
                 or exists (select 1 from organization_roles r where r.organization = o.key
                     and r.user_id = $1 and r.role = 'admin' and r.project is null)))",
        );
        Ok(answer.bind(person).fetch_one(&mut *self.0).await?)
    }

    async fn enter_organization(&mut self, session_hash: &[u8], organization: &str) -> Result<()> {
        // The person before the session, as when an account is disabled.
        for query in [
            "update users set last_organization = $2
             where id = (select user_id from sessions where hash = $1)",
            "update sessions set organization = $2 where hash = $1",
        ] {
            sqlx::query(query).bind(session_hash).bind(organization).execute(&mut *self.0).await?;
        }
        Ok(())
    }
}
