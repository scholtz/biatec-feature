use std::collections::BTreeSet;

use async_trait::async_trait;
use biatec_proto::sha256;
use uuid::Uuid;

use super::Session;
use crate::change::AuditEntry;
use crate::db::{AuditLog, Locks, Quotas, Result, Task};
use crate::limits::Limit;

/// Rows that are added lock the row that they refer to, and cannot be told to do less. So
/// writers lock a row of the table `locks` instead, and the other row only against changes.
/// Reports of edges can then go on while somebody changes a flag.
///
/// The rows exist from the start, and several names share one: to add a row for a new name
/// would lock the space around it, and transactions that wait for that can block each other.
#[derive(Clone, Copy)]
enum Kind {
    Project,
    Organization,
    Person,
    Task,
}

impl Session {
    /// All names of one kind at once, as their rows have to be locked in the same order by
    /// everybody. One statement for all could read them in any order.
    async fn lock(&mut self, kind: Kind, names: &[String]) -> Result<()> {
        // The first byte of a hash that is the same in each version of this program.
        let numbers: BTreeSet<u8> = names.iter().map(|name| sha256(name)[0]).collect();
        for number in numbers {
            let row = sqlx::query("select 1 from locks where kind = ? and number = ? for update");
            row.bind(kind as u8).bind(number).execute(&mut *self.0).await?;
        }
        Ok(())
    }

    /// Whether the project exists. `alone` also keeps others from adding rows that refer to it.
    async fn lock_row(&mut self, project: &str, alone: bool) -> sqlx::Result<bool> {
        let row = sqlx::query(if alone {
            "select 1 from projects where `key` = ? for update"
        } else {
            "select 1 from projects where `key` = ? for share"
        });
        Ok(row.bind(project).fetch_optional(&mut *self.0).await?.is_some())
    }

    /// Returns those that exist. Each row is locked by its primary key: a search by the
    /// organization would lock the entry of that index first, and who adds a row that refers
    /// to the project does that the other way round.
    async fn lock_rows_of(&mut self, organization: &str, alone: bool) -> Result<Vec<String>> {
        let rows =
            sqlx::query_scalar("select `key` from projects where organization = ? order by `key`");
        let keys: Vec<String> = rows.bind(organization).fetch_all(&mut *self.0).await?;
        self.lock(Kind::Project, &keys).await?;
        let mut locked = Vec::with_capacity(keys.len());
        for key in keys {
            // Somebody may have deleted it meanwhile.
            if self.lock_row(&key, alone).await? {
                locked.push(key);
            }
        }
        Ok(locked)
    }

    /// Before adding a row that refers to a person who may be changed later in the same
    /// transaction. The row alone locks the person less, and two transactions that both have
    /// this lesser lock would wait for each other.
    pub(super) async fn claim_person(&mut self, person: Uuid) -> sqlx::Result<()> {
        let row = sqlx::query("select 1 from users where id = ? for update");
        row.bind(person).execute(&mut *self.0).await?;
        Ok(())
    }
}

#[async_trait]
impl Locks for Session {
    async fn lock_project(&mut self, project: &str) -> Result<bool> {
        self.lock(Kind::Project, &[project.to_owned()]).await?;
        Ok(self.lock_row(project, false).await?)
    }

    async fn lock_projects_of(&mut self, organization: &str) -> Result<Vec<String>> {
        Ok(self.lock_rows_of(organization, false).await?)
    }

    async fn keep_project(&mut self, project: &str) -> Result<()> {
        self.lock_row(project, false).await?;
        Ok(())
    }

    async fn claim_project(&mut self, project: &str) -> Result<bool> {
        self.lock(Kind::Project, &[project.to_owned()]).await?;
        Ok(self.lock_row(project, true).await?)
    }

    async fn claim_projects_of(&mut self, organization: &str) -> Result<()> {
        self.lock_rows_of(organization, true).await?;
        Ok(())
    }

    async fn lock_organization(&mut self, organization: &str) -> Result<()> {
        self.lock(Kind::Organization, &[organization.to_owned()]).await?;
        let row = sqlx::query("select 1 from organizations where `key` = ? for share");
        row.bind(organization).execute(&mut *self.0).await?;
        Ok(())
    }

    async fn lock_person(&mut self, person: Uuid) -> Result<()> {
        self.lock(Kind::Person, &[person.to_string()]).await?;
        let row = sqlx::query("select 1 from users where id = ? for share");
        row.bind(person).execute(&mut *self.0).await?;
        Ok(())
    }

    async fn lock_task(&mut self, task: Task) -> Result<()> {
        self.lock(Kind::Task, &[format!("{task:?}")]).await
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
            Limit::Webhooks => "select count(*) from webhooks where organization = ?",
            Limit::Flags => "select count(*) from flags where project = ?",
            Limit::Segments => "select count(*) from segments where project = ?",
            Limit::SdkKeys => "select count(*) from sdk_keys where project = ?",
            Limit::Experiments => {
                "select count(*) from experiments where project = ? and guard_series is null"
            }
            Limit::ChangeRequests | Limit::UrgentChangeRequests => {
                "select count(*) from change_requests where project = ? and status = 'open'"
            }
            Limit::Schedules => {
                "select count(*) from scheduled_changes where project = ? and status in ('waiting', 'paused')"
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
             where user_id = ? and month = ?",
        );
        let updated = update.bind(person).bind(month).execute(&mut *self.0).await?;
        if updated.rows_affected() == 0 {
            let insert = sqlx::query(
                "insert into organization_creations (user_id, month, created)
                 values (?, ?, 1)",
            );
            insert.bind(person).bind(month).execute(&mut *self.0).await?;
        }
        let created = sqlx::query_scalar(
            "select created from organization_creations where user_id = ? and month = ?",
        );
        Ok(created.bind(person).bind(month).fetch_one(&mut *self.0).await?)
    }

    async fn count_organizations_created_by(&mut self, person: Uuid) -> Result<i64> {
        let count = sqlx::query_scalar("select count(*) from organizations where created_by = ?");
        Ok(count.bind(person).fetch_one(&mut *self.0).await?)
    }

    async fn audit_bytes(&mut self, organization: &str, entries: i64) -> Result<i64> {
        let bytes = sqlx::query_scalar(
            "select cast(coalesce(sum(size), 0) as signed)
             from (select at, size from audit where organization = ? order by id desc limit ?) a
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
