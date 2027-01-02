use async_trait::async_trait;
use uuid::Uuid;

use super::row::Json;
use super::statement::Text;
use super::{Session, sql};
use crate::change::AuditEntry;
use crate::db::{AuditLog, Locks, Quotas, Result, Task};
use crate::limits::Limit;

/// Of a row, until the end of the transaction. Whoever adds a row that refers to it only has
/// to read it, which the first two allow. Readers of other statements never wait.
#[derive(Clone, Copy)]
pub enum Lock {
    /// Against changes.
    Keep,
    /// Against others with this lock.
    Write,
    /// Against all others.
    Alone,
}

impl Session {
    /// Whether the project exists.
    pub(super) async fn lock_row(&mut self, project: &str, lock: Lock) -> Result<bool> {
        let row = sql(match lock {
            Lock::Keep => "select 1 from projects with (repeatableread, rowlock) where [key] = @P1",
            Lock::Write => "select 1 from projects with (updlock, rowlock) where [key] = @P1",
            Lock::Alone => "select 1 from projects with (xlock, rowlock) where [key] = @P1",
        });
        Ok(row.bind(project).optional::<i64>(&mut self.db).await?.is_some())
    }

    /// Returns those that exist. One statement for all could lock them in any order.
    async fn lock_rows_of(&mut self, organization: &str, lock: Lock) -> Result<Vec<String>> {
        let rows = sql("select [key] from projects where organization = @P1 order by [key]");
        let mut locked = vec![];
        for key in rows.bind(organization).all::<String>(&mut self.db).await? {
            // Somebody may have deleted it meanwhile.
            if self.lock_row(&key, lock).await? {
                locked.push(key);
            }
        }
        Ok(locked)
    }

    /// Before adding a row that refers to a person who may be changed later in the same
    /// transaction.
    pub(super) async fn claim_person(&mut self, person: Uuid) -> Result<()> {
        let row = sql("select 1 from users with (updlock, rowlock) where id = @P1");
        row.bind(person).run(&mut self.db).await?;
        Ok(())
    }

    /// Whether the environment exists. Always before adding a row that refers to it: the row
    /// would be there before the server looks for the environment, and whoever deletes the
    /// environment would wait for the row.
    pub(super) async fn keep_environment(&mut self, key: &str) -> Result<bool> {
        let row = sql("select 1 from environments with (repeatableread, rowlock)
             where [key] = @P1");
        Ok(row.bind(key).optional::<i64>(&mut self.db).await?.is_some())
    }

    /// Against creating the environment while the counts of an old one with the same key are
    /// deleted.
    pub(super) async fn lock_usage(&mut self, environment: &str) -> Result<()> {
        self.lock_name(&format!("usage:{environment}")).await
    }

    /// Of something that is not a row. It waits as long as a statement does for a row.
    pub(super) async fn lock_name(&mut self, name: &str) -> Result<()> {
        sql("declare @time int = @@lock_timeout, @result int;
             exec @result = sp_getapplock @P1, 'Exclusive', 'Transaction', @time;
             if @result < 0 throw 50002, 'a lock took too long', 1;")
        .bind(name)
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    /// `lock_name` of each, in this order. One round trip for many, though not for all: the
    /// client does not wait for a statement for ever.
    pub(super) async fn lock_names(&mut self, names: &[String]) -> Result<()> {
        for chunk in names.chunks(super::telemetry::ROWS) {
            // A cursor reads the list once. `json_value` would read it again for each name.
            sql("set nocount on;
                declare @time int = @@lock_timeout, @result int, @name nvarchar(255);
                declare names cursor local fast_forward for
                    select value from openjson(@P1) order by cast([key] as int);
                open names;
                fetch next from names into @name;
                while @@fetch_status = 0
                begin
                    exec @result = sp_getapplock @name, 'Exclusive', 'Transaction', @time;
                    if @result < 0 throw 50002, 'a lock took too long', 1;
                    fetch next from names into @name;
                end")
            .bind(Json(chunk))
            .run(&mut self.db)
            .await?;
        }
        Ok(())
    }
}

#[async_trait]
impl Locks for Session {
    async fn lock_project(&mut self, project: &str) -> Result<bool> {
        self.lock_row(project, Lock::Write).await
    }

    async fn lock_projects_of(&mut self, organization: &str) -> Result<Vec<String>> {
        self.lock_rows_of(organization, Lock::Write).await
    }

    async fn keep_project(&mut self, project: &str) -> Result<()> {
        self.lock_row(project, Lock::Keep).await?;
        Ok(())
    }

    async fn claim_project(&mut self, project: &str) -> Result<bool> {
        self.lock_row(project, Lock::Alone).await
    }

    async fn claim_projects_of(&mut self, organization: &str) -> Result<()> {
        self.lock_rows_of(organization, Lock::Alone).await?;
        Ok(())
    }

    async fn lock_organization(&mut self, organization: &str) -> Result<()> {
        let row = sql("select 1 from organizations with (updlock, rowlock) where [key] = @P1");
        row.bind(organization).run(&mut self.db).await?;
        Ok(())
    }

    async fn lock_person(&mut self, person: Uuid) -> Result<()> {
        self.claim_person(person).await
    }

    async fn lock_task(&mut self, task: Task) -> Result<()> {
        self.lock_name(&format!("task:{task:?}")).await
    }
}

#[async_trait]
impl Quotas for Session {
    async fn owner_of(&mut self, project: &str) -> Result<Option<String>> {
        let row = sql("select organization from projects where [key] = @P1");
        row.bind(project).optional(&mut self.db).await
    }

    async fn count(&mut self, what: Limit, owner: &str) -> Result<i64> {
        let query = match what {
            Limit::Projects => "select count(*) from projects where organization = @P1",
            Limit::Members => {
                "select count(distinct user_id) from organization_roles where organization = @P1"
            }
            Limit::Tokens => "select count(*) from organization_tokens where organization = @P1",
            Limit::Invitations => {
                "select count(*) from invitations
                 where organization = @P1 and expires_at > sysutcdatetime()"
            }
            Limit::Webhooks => "select count(*) from webhooks where organization = @P1",
            Limit::Flags => "select count(*) from flags where project = @P1",
            Limit::Segments => "select count(*) from segments where project = @P1",
            Limit::SdkKeys => "select count(*) from sdk_keys where project = @P1",
            Limit::Experiments => {
                "select count(*) from experiments where project = @P1 and guard_series is null"
            }
            Limit::ChangeRequests | Limit::UrgentChangeRequests => {
                "select count(*) from change_requests where project = @P1 and status = 'open'"
            }
            Limit::Schedules => {
                "select count(*) from scheduled_changes where project = @P1 and status in ('waiting', 'paused')"
            }
        };
        sql(query).bind(owner).one(&mut self.db).await
    }

    async fn count_organizations(&mut self) -> Result<i64> {
        sql("select count(*) from organizations").one(&mut self.db).await
    }

    async fn add_organization_creation(&mut self, person: Uuid, month: &str) -> Result<i64> {
        let count = sql("update organization_creations set created = created + 1
             where user_id = @P1 and month = @P2;
             if @@rowcount = 0
                 insert into organization_creations (user_id, month, created)
                 values (@P1, @P2, 1);
             select created from organization_creations where user_id = @P1 and month = @P2");
        count.bind(person).bind(month).one(&mut self.db).await
    }

    async fn count_organizations_created_by(&mut self, person: Uuid) -> Result<i64> {
        let count = sql("select count(*) from organizations where created_by = @P1");
        count.bind(person).one(&mut self.db).await
    }

    async fn audit_bytes(&mut self, organization: &str, entries: i64) -> Result<i64> {
        let bytes = sql("select isnull(sum(size), 0)
             from (select top (@P2) at, size from audit where organization = @P1
                   order by id desc) a
             where at > dateadd(day, -1, sysutcdatetime())");
        bytes.bind(organization).bind(entries).one(&mut self.db).await
    }

    async fn has_entries(&mut self, organization: &str, quota: &str, entries: i64) -> Result<bool> {
        let recent =
            sql("select cast(iif(at > dateadd(day, -1, sysutcdatetime()), 1, 0) as bit) from audit
             where organization = @P1 and quota = @P2
             order by id desc offset @P3 rows fetch next 1 rows only");
        let recent = recent.bind(organization).bind(quota).bind(entries - 1);
        Ok(recent.optional(&mut self.db).await? == Some(true))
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
        sql("insert into audit (actor, action, project, environment, target, before, after,
                 organization, quota)
             values (@P1, @P2, @P3, @P4, @P5, @P6, @P7, @P8, @P9)")
        .bind(Text(entry.actor))
        .bind(entry.action)
        .bind(entry.project)
        .bind(entry.environment)
        .bind(Text(entry.target))
        .bind(entry.before.map(Json))
        .bind(entry.after.map(Json))
        .bind(organization)
        .bind(quota)
        .run(&mut self.db)
        .await?;
        Ok(())
    }
}
