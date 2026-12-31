use async_trait::async_trait;
use uuid::Uuid;

use super::{MySql, Session};
use crate::db::{
    GitSourceApplied, GitSourceChanges, GitSourceRecord, GitSourceSettings, GitSources, Result,
};

/// The columns of a record, from `git_sources s` and `projects p`.
const COLUMNS: &str = "select s.id, s.project, s.environment, p.organization, s.url, s.token,
    s.author_id, s.author, s.content_hash, s.managed, s.flag_problems, s.problem, s.checked_at,
    s.applied_at from git_sources s join projects p on p.`key` = s.project";

#[async_trait]
impl GitSources for MySql {
    async fn git_sources(&self, project: &str) -> Result<Vec<GitSourceRecord>> {
        let query = format!("{COLUMNS} where s.project = ? order by s.environment");
        let rows = sqlx::query_as(sqlx::AssertSqlSafe(query));
        Ok(rows.bind(project).fetch_all(&self.pool).await?)
    }

    async fn due_git_sources(&self, now: i64, limit: i64) -> Result<Vec<GitSourceRecord>> {
        let query = format!(
            "{COLUMNS} join organizations o on o.`key` = p.organization
             where s.lease_until <= ? and not o.blocked order by s.lease_until, s.id limit ?"
        );
        let rows = sqlx::query_as(sqlx::AssertSqlSafe(query));
        Ok(rows.bind(now).bind(limit).fetch_all(&self.pool).await?)
    }

    async fn claim_git_source(&self, id: Uuid, holder: &str, now: i64, until: i64) -> Result<bool> {
        let claim = sqlx::query(
            "update git_sources set lease_until = ?, holder = ?
             where id = ? and lease_until <= ?",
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
            "update git_sources set problem = ?, checked_at = ?, lease_until = ?, holder = ''
             where id = ? and holder = ?",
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
        let query = format!("{COLUMNS} where s.project = ? and s.environment = ?");
        let row = sqlx::query_as(sqlx::AssertSqlSafe(query));
        Ok(row.bind(project).bind(environment).fetch_optional(&mut *self.0).await?)
    }

    async fn save_git_source(&mut self, source: &GitSourceSettings<'_>) -> Result<()> {
        let insert = sqlx::query(
            "insert into git_sources (id, project, environment, url, token, author_id, author,
                 managed, flag_problems)
             values (?, ?, ?, ?, ?, ?, ?, '[]', '[]')
             as new on duplicate key update
                 content_hash = if(git_sources.url = new.url, git_sources.content_hash, ''),
                 url = new.url, token = new.token,
                 author_id = new.author_id, author = new.author,
                 problem = '', lease_until = 0, holder = ''",
        );
        let insert = insert.bind(source.id).bind(source.project).bind(source.environment);
        let insert = insert.bind(source.url).bind(source.token);
        insert.bind(source.author_id).bind(source.author).execute(&mut *self.0).await?;
        Ok(())
    }

    async fn delete_git_source(&mut self, project: &str, environment: &str) -> Result<bool> {
        let delete = sqlx::query("delete from git_sources where project = ? and environment = ?");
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
            "update git_sources set lease_until = ?, holder = ?
             where project = ? and environment = ?",
        );
        let reset = reset.bind(until).bind(holder).bind(project).bind(environment);
        Ok(reset.execute(&mut *self.0).await?.rows_affected() > 0)
    }

    async fn hold_git_source(&mut self, id: Uuid, holder: &str) -> Result<bool> {
        let hold = sqlx::query("select 1 from git_sources where id = ? and holder = ? for update");
        Ok(hold.bind(id).bind(holder).fetch_optional(&mut *self.0).await?.is_some())
    }

    async fn applied_git_source(
        &mut self,
        id: Uuid,
        holder: &str,
        applied: &GitSourceApplied<'_>,
    ) -> Result<()> {
        let update = sqlx::query(
            "update git_sources set content_hash = ?, managed = ?, flag_problems = ?,
                 problem = '', checked_at = ?, applied_at = ?, lease_until = ?, holder = ''
             where id = ? and holder = ?",
        );
        let update = update.bind(applied.content_hash).bind(applied.managed);
        let update = update.bind(applied.flag_problems).bind(applied.now).bind(applied.now);
        let update = update.bind(applied.next);
        update.bind(id).bind(holder).execute(&mut *self.0).await?;
        Ok(())
    }
}
