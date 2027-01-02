use async_trait::async_trait;
use uuid::Uuid;

use super::Session;
use crate::change::AuditEntry;
use crate::db::{AuditLog, Locks, Quotas, Result, Task};
use crate::limits::Limit;

/// `for update` would wait for everybody who has added a row that refers to the locked
/// one. `for no key update` does not.
#[async_trait]
impl Locks for Session {
    async fn lock_project(&mut self, project: &str) -> Result<bool> {
        let row = sqlx::query("select key from projects where key = $1 for no key update");
        Ok(row.bind(project).fetch_optional(&mut *self.0).await?.is_some())
    }

    async fn lock_projects_of(&mut self, organization: &str) -> Result<Vec<String>> {
        let rows = sqlx::query_scalar(
            "select key from projects where organization = $1 order by key for no key update",
        );
        Ok(rows.bind(organization).fetch_all(&mut *self.0).await?)
    }

    async fn keep_project(&mut self, project: &str) -> Result<()> {
        let row = sqlx::query("select 1 from projects where key = $1 for key share");
        row.bind(project).execute(&mut *self.0).await?;
        Ok(())
    }

    async fn claim_project(&mut self, project: &str) -> Result<bool> {
        let row = sqlx::query("select 1 from projects where key = $1 for update");
        Ok(row.bind(project).fetch_optional(&mut *self.0).await?.is_some())
    }

    async fn claim_projects_of(&mut self, organization: &str) -> Result<()> {
        sqlx::query("select 1 from projects where organization = $1 order by key for update")
            .bind(organization)
            .execute(&mut *self.0)
            .await?;
        Ok(())
    }

    async fn lock_organization(&mut self, organization: &str) -> Result<()> {
        let row = sqlx::query("select 1 from organizations where key = $1 for no key update");
        row.bind(organization).execute(&mut *self.0).await?;
        Ok(())
    }

    async fn lock_person(&mut self, person: Uuid) -> Result<()> {
        let row = sqlx::query("select 1 from users where id = $1 for no key update");
        row.bind(person).execute(&mut *self.0).await?;
        Ok(())
    }

    async fn lock_task(&mut self, task: Task) -> Result<()> {
        // Any numbers that nothing else uses.
        let number: i64 = match task {
            Task::Setup => 0x6269_6174_6563,
            Task::CreateOrganization => 0x6f72_6773,
            Task::Invoicing => 0x696e_766f,
            Task::Alerts => 0x616c_7274,
        };
        sqlx::query("select pg_advisory_xact_lock($1)").bind(number).execute(&mut *self.0).await?;
        Ok(())
    }
}

#[async_trait]
impl Quotas for Session {
    async fn owner_of(&mut self, project: &str) -> Result<Option<String>> {
        let row = sqlx::query_scalar("select organization from projects where key = $1");
        Ok(row.bind(project).fetch_optional(&mut *self.0).await?)
    }

    async fn count(&mut self, what: Limit, owner: &str) -> Result<i64> {
        let query = match what {
            Limit::Projects => "select count(*) from projects where organization = $1",
            Limit::Members => {
                "select count(distinct user_id) from organization_roles where organization = $1"
            }
            Limit::Tokens => "select count(*) from organization_tokens where organization = $1",
            Limit::Invitations => {
                "select count(*) from invitations where organization = $1 and expires_at > now()"
            }
            Limit::Webhooks => "select count(*) from webhooks where organization = $1",
            Limit::Flags => "select count(*) from flags where project = $1",
            Limit::Segments => "select count(*) from segments where project = $1",
            Limit::SdkKeys => "select count(*) from sdk_keys where project = $1",
            Limit::Experiments => {
                "select count(*) from experiments where project = $1 and guard_series is null"
            }
            Limit::ChangeRequests | Limit::UrgentChangeRequests => {
                "select count(*) from change_requests where project = $1 and status = 'open'"
            }
            Limit::Schedules => {
                "select count(*) from scheduled_changes where project = $1 and status in ('waiting', 'paused')"
            }
        };
        Ok(sqlx::query_scalar(query).bind(owner).fetch_one(&mut *self.0).await?)
    }

    async fn count_organizations(&mut self) -> Result<i64> {
        let count = sqlx::query_scalar("select count(*) from organizations");
        Ok(count.fetch_one(&mut *self.0).await?)
    }

    async fn add_organization_creation(&mut self, person: Uuid, month: &str) -> Result<i64> {
        let update = sqlx::query(
            "update organization_creations set created = created + 1
             where user_id = $1 and month = $2",
        );
        let updated = update.bind(person).bind(month).execute(&mut *self.0).await?;
        if updated.rows_affected() == 0 {
            let insert = sqlx::query(
                "insert into organization_creations (user_id, month, created)
                 values ($1, $2, 1)",
            );
            insert.bind(person).bind(month).execute(&mut *self.0).await?;
        }
        let created = sqlx::query_scalar(
            "select created from organization_creations where user_id = $1 and month = $2",
        );
        Ok(created.bind(person).bind(month).fetch_one(&mut *self.0).await?)
    }

    async fn count_organizations_created_by(&mut self, person: Uuid) -> Result<i64> {
        let count = sqlx::query_scalar("select count(*) from organizations where created_by = $1");
        Ok(count.bind(person).fetch_one(&mut *self.0).await?)
    }

    async fn audit_bytes(&mut self, organization: &str, entries: i64) -> Result<i64> {
        let bytes = sqlx::query_scalar(
            "select coalesce(sum(coalesce(pg_column_size(before), 0)
                 + coalesce(pg_column_size(after), 0)), 0)::bigint
             from (select * from audit where organization = $1 order by id desc limit $2) a
             where at > now() - interval '1 day'",
        );
        Ok(bytes.bind(organization).bind(entries).fetch_one(&mut *self.0).await?)
    }

    async fn has_entries(&mut self, organization: &str, quota: &str, entries: i64) -> Result<bool> {
        let recent: Option<bool> = sqlx::query_scalar(
            "select at > now() - interval '1 day' from audit
             where organization = $1 and quota = $2 order by id desc offset $3 limit 1",
        )
        .bind(organization)
        .bind(quota)
        .bind(entries - 1)
        .fetch_optional(&mut *self.0)
        .await?;
        Ok(recent == Some(true))
    }
}

#[async_trait]
impl AuditLog for Session {
    async fn append(
        &mut self,
        organization: &str,
        entry: AuditEntry<'_>,
        quota: Option<&str>,
    ) -> Result<()> {
        sqlx::query(
            "insert into audit (actor, action, project, environment, target, before, after,
                 organization, quota)
             values ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .bind(entry.actor)
        .bind(entry.action)
        .bind(entry.project)
        .bind(entry.environment)
        .bind(entry.target)
        .bind(entry.before)
        .bind(entry.after)
        .bind(organization)
        .bind(quota)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }
}
