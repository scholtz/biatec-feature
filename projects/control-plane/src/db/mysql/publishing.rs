use std::collections::BTreeMap;

use async_trait::async_trait;
use sqlx::types::Json;

use super::Session;
use crate::db::{
    ActiveConfig, ActiveFlag, ActiveKey, LastSnapshot, NewSnapshot, ProjectEnvironment, Publishing,
    Result, RunningRecord,
};
use crate::model::Matcher;

#[async_trait]
impl Publishing for Session {
    async fn active_flags(&mut self, project: &str) -> Result<Vec<ActiveFlag>> {
        let rows = sqlx::query_as(
            "select `key`, type as flag_type, variants, metadata, client_visible from flags
             where project = ? and not archived order by `key`",
        );
        Ok(rows.bind(project).fetch_all(&mut *self.0).await?)
    }

    async fn active_configs(
        &mut self,
        project: &str,
        environment: Option<&str>,
    ) -> Result<Vec<ActiveConfig>> {
        let rows = sqlx::query_as(
            "select c.flag, c.environment, c.config
             from flag_configs c join flags f on f.project = c.project and f.`key` = c.flag
             where c.project = ? and not f.archived and (? is null or c.environment = ?)",
        );
        Ok(rows.bind(project).bind(environment).bind(environment).fetch_all(&mut *self.0).await?)
    }

    async fn segment_rules(&mut self, project: &str) -> Result<BTreeMap<String, Matcher>> {
        let rows = sqlx::query_as("select `key`, rule from segments where project = ?");
        let rows: Vec<(String, Json<Matcher>)> = rows.bind(project).fetch_all(&mut *self.0).await?;
        Ok(rows.into_iter().map(|(key, rule)| (key, rule.0)).collect())
    }

    async fn stopped_until(&mut self, project: &str) -> Result<i64> {
        let until = sqlx::query_scalar(
            "select s.until_at from billing_stops s
             join projects p on p.organization = s.organization where p.`key` = ?",
        );
        let until = until.bind(project).fetch_optional(&mut *self.0).await?;
        Ok(until.unwrap_or_default())
    }

    async fn experiments_in(&mut self, project: &str) -> Result<Vec<RunningRecord>> {
        let rows = sqlx::query_as(
            "select environment, id, `key`, flag,
                 case when guard_series is null then status else 'running' end as status from experiments x
             where project = ? and status in ('running', 'draft')
                 -- An experiment has the split of its flag to itself.
                 and not (guard_series is not null and exists (select 1 from experiments r
                     where r.project = x.project and r.flag = x.flag
                         and r.environment = x.environment and r.status = 'running'))
             order by `key`",
        );
        Ok(rows.bind(project).fetch_all(&mut *self.0).await?)
    }

    async fn active_keys(&mut self, project: &str) -> Result<Vec<ActiveKey>> {
        let rows = sqlx::query_as(
            "select environment, hash, kind from sdk_keys where project = ?
                 and not exists (select 1 from projects p
                     join organizations o on o.`key` = p.organization where p.`key` = ? and o.blocked)
             order by hash",
        );
        Ok(rows.bind(project).bind(project).fetch_all(&mut *self.0).await?)
    }

    async fn environments_of(
        &mut self,
        project: &str,
        environment: Option<&str>,
    ) -> Result<Vec<ProjectEnvironment>> {
        let rows = sqlx::query_as(
            "select e.`key`, e.protected and o.approvals as needs_approval
             from environments e, projects p join organizations o on o.`key` = p.organization
             where p.`key` = ? and (? is null or e.`key` = ?) order by e.position, e.`key`",
        );
        Ok(rows.bind(project).bind(environment).bind(environment).fetch_all(&mut *self.0).await?)
    }

    async fn last_snapshot(
        &mut self,
        project: &str,
        environment: &str,
    ) -> Result<Option<LastSnapshot>> {
        let row = sqlx::query_as(
            "select revision, checksum, octet_length(content) as size from snapshots
             where project = ? and environment = ? order by revision desc limit 1",
        );
        Ok(row.bind(project).bind(environment).fetch_optional(&mut *self.0).await?)
    }

    async fn insert_snapshot(&mut self, snapshot: &NewSnapshot<'_>) -> Result<()> {
        sqlx::query(
            "insert into snapshots (project, environment, revision, schema_version, checksum,
                 content)
             values (?, ?, ?, ?, ?, ?)",
        )
        .bind(snapshot.project)
        .bind(snapshot.environment)
        .bind(snapshot.revision)
        .bind(snapshot.schema_version)
        .bind(snapshot.checksum)
        .bind(snapshot.content)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn delete_snapshots(
        &mut self,
        project: &str,
        environment: &str,
        until: i64,
    ) -> Result<()> {
        sqlx::query(
            "delete from snapshots where project = ? and environment = ? and revision <= ?",
        )
        .bind(project)
        .bind(environment)
        .bind(until)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn announce(&mut self) -> Result<()> {
        sqlx::query("insert into signals () values ()").execute(&mut *self.0).await?;
        Ok(())
    }
}
