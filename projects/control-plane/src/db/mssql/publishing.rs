use std::collections::BTreeMap;

use async_trait::async_trait;

use super::row::Json;
use super::{Session, sql};
use crate::db::{
    ActiveConfig, ActiveFlag, ActiveKey, LastSnapshot, NewSnapshot, ProjectEnvironment, Publishing,
    Result, RunningRecord,
};
use crate::model::Matcher;

#[async_trait]
impl Publishing for Session {
    async fn active_flags(&mut self, project: &str) -> Result<Vec<ActiveFlag>> {
        let rows =
            sql("select [key], type as flag_type, variants, metadata, client_visible from flags
             where project = @P1 and archived = 0 order by [key]");
        rows.bind(project).all(&mut self.db).await
    }

    async fn active_configs(
        &mut self,
        project: &str,
        environment: Option<&str>,
    ) -> Result<Vec<ActiveConfig>> {
        let rows = sql("select c.flag, c.environment, c.config
             from flag_configs c join flags f on f.project = c.project and f.[key] = c.flag
             where c.project = @P1 and f.archived = 0
                 and (@P2 is null or c.environment = @P2)");
        rows.bind(project).bind(environment).all(&mut self.db).await
    }

    async fn segment_rules(&mut self, project: &str) -> Result<BTreeMap<String, Matcher>> {
        let rows = sql("select [key], [rule] from segments where project = @P1");
        let rows: Vec<(String, Json<Matcher>)> = rows.bind(project).all(&mut self.db).await?;
        Ok(rows.into_iter().map(|(key, rule)| (key, rule.0)).collect())
    }

    async fn stopped_until(&mut self, project: &str) -> Result<i64> {
        let until = sql("select isnull(max(s.until_at), 0) from billing_stops s
             join projects p on p.organization = s.organization where p.[key] = @P1");
        until.bind(project).one(&mut self.db).await
    }

    async fn experiments_in(&mut self, project: &str) -> Result<Vec<RunningRecord>> {
        let rows = sql("select environment, id, [key], flag,
                 case when guard_series is null then status else 'running' end as status from experiments x
             where project = @P1 and status in ('running', 'draft')
                 -- An experiment has the split of its flag to itself.
                 and not (guard_series is not null and exists (select 1 from experiments r
                     where r.project = x.project and r.flag = x.flag
                         and r.environment = x.environment and r.status = 'running'))
             order by [key]");
        rows.bind(project).all(&mut self.db).await
    }

    async fn active_keys(&mut self, project: &str) -> Result<Vec<ActiveKey>> {
        let rows = sql("select environment, hash, kind from sdk_keys where project = @P1
                 and not exists (select 1 from projects p
                     join organizations o on o.[key] = p.organization
                     where p.[key] = @P1 and o.blocked = 1)
             order by hash");
        rows.bind(project).all(&mut self.db).await
    }

    async fn environments_of(
        &mut self,
        project: &str,
        environment: Option<&str>,
    ) -> Result<Vec<ProjectEnvironment>> {
        let rows = sql("select e.[key], e.protected & o.approvals as needs_approval
             from environments e cross join projects p
             join organizations o on o.[key] = p.organization
             where p.[key] = @P1 and (@P2 is null or e.[key] = @P2)
             order by e.position, e.[key]");
        rows.bind(project).bind(environment).all(&mut self.db).await
    }

    async fn last_snapshot(
        &mut self,
        project: &str,
        environment: &str,
    ) -> Result<Option<LastSnapshot>> {
        let row = sql("select top (1) revision, checksum, cast(datalength(content) as int) as size
             from snapshots where project = @P1 and environment = @P2 order by revision desc");
        row.bind(project).bind(environment).optional(&mut self.db).await
    }

    async fn insert_snapshot(&mut self, snapshot: &NewSnapshot<'_>) -> Result<()> {
        self.keep_environment(snapshot.environment).await?;
        sql("insert into snapshots (project, environment, revision, schema_version, checksum,
                 content)
             values (@P1, @P2, @P3, @P4, @P5, @P6)")
        .bind(snapshot.project)
        .bind(snapshot.environment)
        .bind(snapshot.revision)
        .bind(snapshot.schema_version)
        .bind(snapshot.checksum)
        .bind(snapshot.content)
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    async fn delete_snapshots(
        &mut self,
        project: &str,
        environment: &str,
        until: i64,
    ) -> Result<()> {
        let query = sql("delete from snapshots
             where project = @P1 and environment = @P2 and revision <= @P3");
        query.bind(project).bind(environment).bind(until).run(&mut self.db).await?;
        Ok(())
    }

    async fn announce(&mut self) -> Result<()> {
        sql("insert into signals default values").run(&mut self.db).await?;
        Ok(())
    }
}
