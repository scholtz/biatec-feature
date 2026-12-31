use async_trait::async_trait;
use uuid::Uuid;

use super::{Postgres, Session};
use crate::db::{
    GitSourceApplied, GitSourceChanges, GitSourceRecord, GitSourceSettings, GitSources, Result,
};

/// The columns of a record, from `git_sources s` and `projects p`.
const COLUMNS: &str = "select s.id, s.project, s.environment, p.organization, s.url, s.token,
    s.author_id, s.author, s.content_hash, s.managed, s.flag_problems, s.problem, s.checked_at,
    s.applied_at from git_sources s join projects p on p.key = s.project";

#[async_trait]
impl GitSources for Postgres {
    async fn git_sources(&self, project: &str) -> Result<Vec<GitSourceRecord>> {
        let query = format!("{COLUMNS} where s.project = $1 order by s.environment");
        let rows = sqlx::query_as(sqlx::AssertSqlSafe(query));
        Ok(rows.bind(project).fetch_all(&self.pool).await?)
    }

    async fn due_git_sources(&self, now: i64, limit: i64) -> Result<Vec<GitSourceRecord>> {
        let query = format!(
            "{COLUMNS} join organizations o on o.key = p.organization
             where s.lease_until <= $1 and not o.blocked order by s.lease_until, s.id limit $2"
        );
        let rows = sqlx::query_as(sqlx::AssertSqlSafe(query));
        Ok(rows.bind(now).bind(limit).fetch_all(&self.pool).await?)
    }

    async fn claim_git_source(&self, id: Uuid, holder: &str, now: i64, until: i64) -> Result<bool> {
        let claim = sqlx::query(
            "update git_sources set lease_until = $1, holder = $2
             where id = $3 and lease_until <= $4",
        );
        let claim = claim.bind(until).bind(holder).bind(id).bind(now);
        Ok(claim.execute(&self.pool).await?.rows_affected() == 1)
    }

    async fn settle_git_source(
        &self,
        id: Uuid,
        holder: &str,
        problem: &str,
        now: i64,
        next: i64,
    ) -> Result<()> {
        let settle = sqlx::query(
            "update git_sources set problem = $1, checked_at = $2, lease_until = $3, holder = ''
             where id = $4 and holder = $5",
        );
        settle.bind(problem).bind(now).bind(next).bind(id).bind(holder).execute(&self.pool).await?;
        Ok(())
    }
}

#[async_trait]
impl GitSourceChanges for Session {
    async fn git_source(
        &mut self,
        project: &str,
        environment: &str,
    ) -> Result<Option<GitSourceRecord>> {
        let query = format!("{COLUMNS} where s.project = $1 and s.environment = $2");
        let row = sqlx::query_as(sqlx::AssertSqlSafe(query));
        Ok(row.bind(project).bind(environment).fetch_optional(&mut *self.0).await?)
    }

    async fn save_git_source(&mut self, source: &GitSourceSettings<'_>) -> Result<()> {
        let insert = sqlx::query(
            "insert into git_sources (id, project, environment, url, token, author_id, author)
             values ($1, $2, $3, $4, $5, $6, $7)
             on conflict (project, environment) do update set url = excluded.url,
                 token = excluded.token, author_id = excluded.author_id, author = excluded.author,
                 content_hash = case when git_sources.url = excluded.url
                     then git_sources.content_hash else '' end,
                 problem = '', lease_until = 0, holder = ''",
        );
        let insert = insert.bind(source.id).bind(source.project).bind(source.environment);
        let insert = insert.bind(source.url).bind(source.token);
        insert.bind(source.author_id).bind(source.author).execute(&mut *self.0).await?;
        Ok(())
    }

    async fn delete_git_source(&mut self, project: &str, environment: &str) -> Result<bool> {
        let delete = sqlx::query("delete from git_sources where project = $1 and environment = $2");
        let delete = delete.bind(project).bind(environment);
        Ok(delete.execute(&mut *self.0).await?.rows_affected() > 0)
    }

    async fn claim_git_source_anew(
        &mut self,
        project: &str,
        environment: &str,
        holder: &str,
        until: i64,
    ) -> Result<bool> {
        let reset = sqlx::query(
            "update git_sources set lease_until = $3, holder = $4
             where project = $1 and environment = $2",
        );
        let reset = reset.bind(project).bind(environment).bind(until).bind(holder);
        Ok(reset.execute(&mut *self.0).await?.rows_affected() > 0)
    }

    async fn hold_git_source(&mut self, id: Uuid, holder: &str) -> Result<bool> {
        let hold =
            sqlx::query("select 1 from git_sources where id = $1 and holder = $2 for update");
        Ok(hold.bind(id).bind(holder).fetch_optional(&mut *self.0).await?.is_some())
    }

    async fn applied_git_source(
        &mut self,
        id: Uuid,
        holder: &str,
        applied: &GitSourceApplied<'_>,
    ) -> Result<()> {
        let update = sqlx::query(
            "update git_sources set content_hash = $1, managed = $2, flag_problems = $3,
                 problem = '', checked_at = $4, applied_at = $4, lease_until = $5, holder = ''
             where id = $6 and holder = $7",
        );
        let update = update.bind(applied.content_hash).bind(applied.managed);
        let update = update.bind(applied.flag_problems).bind(applied.now).bind(applied.next);
        update.bind(id).bind(holder).execute(&mut *self.0).await?;
        Ok(())
    }
}
