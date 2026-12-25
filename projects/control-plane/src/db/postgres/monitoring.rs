use async_trait::async_trait;

use super::Postgres;
use crate::db::{Connections, EdgeCount, Monitoring, Result};

#[async_trait]
impl Monitoring for Postgres {
    async fn ping(&self) -> Result<()> {
        sqlx::query("select 1").execute(&self.pool).await?;
        Ok(())
    }

    fn connections(&self) -> Connections {
        Connections { open: self.pool.size() as usize, idle: self.pool.num_idle() }
    }

    async fn edge_counts(&self) -> Result<Vec<EdgeCount>> {
        let rows = sqlx::query_as(
            "select v.key as environment, count(e.instance_id) as online,
                    count(e.instance_id) filter (where exists (
                        select 1 from snapshots s where s.environment = v.key
                        group by s.project
                        having max(s.revision) is distinct from
                            (e.revisions->>s.project)::numeric)) as behind
             from environments v
             left join edges e on e.environment = v.key
                 and e.seen_at > now() - interval '30 seconds'
             group by v.key order by v.key",
        );
        Ok(rows.fetch_all(&self.pool).await?)
    }
}
