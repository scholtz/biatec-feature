use async_trait::async_trait;

use super::MySql;
use crate::db::{Connections, EdgeCount, Monitoring, Result};

#[async_trait]
impl Monitoring for MySql {
    async fn ping(&self) -> Result<()> {
        sqlx::query("select 1").execute(&self.pool).await?;
        Ok(())
    }

    fn connections(&self) -> Connections {
        Connections { open: self.pool.size() as usize, idle: self.pool.num_idle() }
    }

    async fn edge_counts(&self) -> Result<Vec<EdgeCount>> {
        let rows = sqlx::query_as(
            "with latest (environment, project, revision) as (
                 select environment, project, max(revision) from snapshots
                 group by environment, project)
             select v.`key` as environment, count(e.instance_id) as online,
                 count(if(exists (
                     select 1 from latest l where l.environment = v.`key`
                       and not (l.revision <=>
                           json_extract(e.revisions, concat('$.\"', l.project, '\"')))),
                     e.instance_id, null)) as behind
             from environments v
             left join edges e on e.environment = v.`key`
                 and e.seen_at > now(6) - interval 30 second
             group by v.`key` order by v.`key`",
        );
        Ok(rows.fetch_all(&self.pool).await?)
    }
}
