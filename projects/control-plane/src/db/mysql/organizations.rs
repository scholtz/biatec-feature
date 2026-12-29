use async_trait::async_trait;
use uuid::Uuid;

use super::Session;
use crate::db::{OrganizationRecord, Organizations, Result};

impl Session {
    /// Before an organization is deleted. A sign-in locks the person and then their
    /// organization, and to delete it first would do that the other way round.
    ///
    /// Each row is changed by its primary key: a search in the other index would lock the
    /// entry there before the row, and who changes the row does that the other way round too.
    async fn leave_organization(&mut self, key: &str) -> sqlx::Result<()> {
        let people = sqlx::query_scalar("select id from users where last_organization = ?");
        let people: Vec<Uuid> = people.bind(key).fetch_all(&mut *self.0).await?;
        for person in people {
            let row = sqlx::query(
                "update users force index (primary) set last_organization = null
                 where id = ? and last_organization = ?",
            );
            row.bind(person).bind(key).execute(&mut *self.0).await?;
        }
        let sessions = sqlx::query_scalar("select hash from sessions where organization = ?");
        let sessions: Vec<Vec<u8>> = sessions.bind(key).fetch_all(&mut *self.0).await?;
        for session in sessions {
            let row = sqlx::query(
                "update sessions force index (primary) set organization = null
                 where hash = ? and organization = ?",
            );
            row.bind(session).bind(key).execute(&mut *self.0).await?;
        }
        Ok(())
    }
}

#[async_trait]
impl Organizations for Session {
    async fn organization_creator(&mut self, key: &str) -> Result<Option<Uuid>> {
        let row = sqlx::query_scalar("select created_by from organizations where `key` = ?");
        Ok(row.bind(key).fetch_one(&mut *self.0).await?)
    }

    async fn insert_organization(
        &mut self,
        key: &str,
        name: &str,
        approvals: bool,
        creator: Uuid,
    ) -> Result<()> {
        self.claim_person(creator).await?;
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
        self.leave_organization(key).await?;
        for query in [
            "insert into erasures (project) select `key` from projects where organization = ?",
            "insert into erasures (experiment)
             select e.id from experiments e join projects p on p.`key` = e.project
             where p.organization = ?",
            // A webhook is locked before its deliveries.
            "select 1 from webhooks where organization = ? order by id for update",
            "delete d from webhook_deliveries d join webhooks w on w.id = d.webhook
             where w.organization = ?",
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
