use async_trait::async_trait;
use uuid::Uuid;

use super::Session;
use crate::change::AuditEntry;
use crate::db::{AuditLog, Locks, Quotas, Result, Task};
use crate::limits::Limit;

/// Rows that are added lock the row that they refer to, and cannot be told to do less. So
/// writers lock a row of the table `locks` instead, and the other row only against changes.
/// Reports of edges can then go on while somebody changes a flag. A name stays in the table.
impl Session {
    async fn lock(&mut self, name: String) -> Result<()> {
        sqlx::query(
            "insert into locks (name) values (?) on duplicate key update name = locks.name",
        )
        .bind(name)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }
}

#[async_trait]
impl Locks for Session {
    async fn lock_project(&mut self, project: &str) -> Result<bool> {
        self.lock(format!("project {project}")).await?;
        let row = sqlx::query("select 1 from projects where `key` = ? for share");
        Ok(row.bind(project).fetch_optional(&mut *self.0).await?.is_some())
    }

    async fn lock_projects_of(&mut self, organization: &str) -> Result<Vec<String>> {
        let rows =
            sqlx::query_scalar("select `key` from projects where organization = ? order by `key`");
        let keys: Vec<String> = rows.bind(organization).fetch_all(&mut *self.0).await?;
        let mut locked = Vec::with_capacity(keys.len());
        for key in keys {
            // Somebody may have deleted it meanwhile.
            if self.lock_project(&key).await? {
                locked.push(key);
            }
        }
        Ok(locked)
    }

    async fn keep_project(&mut self, project: &str) -> Result<()> {
        let row = sqlx::query("select 1 from projects where `key` = ? for share");
        row.bind(project).execute(&mut *self.0).await?;
        Ok(())
    }

    async fn claim_project(&mut self, project: &str) -> Result<bool> {
        self.lock(format!("project {project}")).await?;
        let row = sqlx::query("select 1 from projects where `key` = ? for update");
        Ok(row.bind(project).fetch_optional(&mut *self.0).await?.is_some())
    }

    async fn claim_projects_of(&mut self, organization: &str) -> Result<()> {
        let rows =
            sqlx::query_scalar("select `key` from projects where organization = ? order by `key`");
        let keys: Vec<String> = rows.bind(organization).fetch_all(&mut *self.0).await?;
        for key in keys {
            self.claim_project(&key).await?;
        }
        Ok(())
    }

    async fn lock_organization(&mut self, organization: &str) -> Result<()> {
        self.lock(format!("organization {organization}")).await?;
        let row = sqlx::query("select 1 from organizations where `key` = ? for share");
        row.bind(organization).execute(&mut *self.0).await?;
        Ok(())
    }

    async fn lock_person(&mut self, person: Uuid) -> Result<()> {
        self.lock(format!("person {person}")).await?;
        let row = sqlx::query("select 1 from users where id = ? for share");
        row.bind(person).execute(&mut *self.0).await?;
        Ok(())
    }

    async fn lock_task(&mut self, task: Task) -> Result<()> {
        self.lock(format!("task {task:?}")).await
    }
}

#[async_trait]
impl Quotas for Session {
    async fn owner_of(&mut self, project: &str) -> Result<Option<String>> {
        let row = sqlx::query_scalar("select organization from projects where `key` = ?");
        Ok(row.bind(project).fetch_optional(&mut *self.0).await?)
    }

    async fn count(&mut self, what: Limit, owner: &str) -> Result<i64> {
        let query = match what {
            Limit::Projects => "select count(*) from projects where organization = ?",
            Limit::Members => {
                "select count(distinct user_id) from organization_roles where organization = ?"
            }
            Limit::Tokens => "select count(*) from organization_tokens where organization = ?",
            Limit::Invitations => {
                "select count(*) from invitations where organization = ? and expires_at > now(6)"
            }
            Limit::Flags => "select count(*) from flags where project = ?",
            Limit::Segments => "select count(*) from segments where project = ?",
            Limit::SdkKeys => "select count(*) from sdk_keys where project = ?",
            Limit::Experiments => "select count(*) from experiments where project = ?",
            Limit::ChangeRequests | Limit::UrgentChangeRequests => {
                "select count(*) from change_requests where project = ? and status = 'open'"
            }
        };
        Ok(sqlx::query_scalar(query).bind(owner).fetch_one(&mut *self.0).await?)
    }

    async fn count_organizations(&mut self) -> Result<i64> {
        let count = sqlx::query_scalar("select count(*) from organizations");
        Ok(count.fetch_one(&mut *self.0).await?)
    }

    async fn count_organizations_created_by(&mut self, person: Uuid) -> Result<i64> {
        let count = sqlx::query_scalar("select count(*) from organizations where created_by = ?");
        Ok(count.bind(person).fetch_one(&mut *self.0).await?)
    }

    async fn audit_bytes(&mut self, organization: &str, entries: i64) -> Result<i64> {
        let bytes = sqlx::query_scalar(
            "select cast(coalesce(sum(coalesce(json_storage_size(`before`), 0)
                 + coalesce(json_storage_size(after), 0)), 0) as signed)
             from (select * from audit where organization = ? order by id desc limit ?) a
             where at > now(6) - interval 1 day",
        );
        Ok(bytes.bind(organization).bind(entries).fetch_one(&mut *self.0).await?)
    }

    async fn has_entries(&mut self, organization: &str, quota: &str, entries: i64) -> Result<bool> {
        let recent: Option<bool> = sqlx::query_scalar(
            "select at > now(6) - interval 1 day from audit
             where organization = ? and quota = ? order by id desc limit 1 offset ?",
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
            "insert into audit (actor, action, project, environment, target, `before`, after,
                 organization, quota)
             values (?, ?, ?, ?, ?, ?, ?, ?, ?)",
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
