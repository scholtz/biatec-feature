use async_trait::async_trait;

use super::{SqlServer, sql};
use crate::db::{Connections, EdgeCount, Monitoring, Result};

#[async_trait]
impl Monitoring for SqlServer {
    async fn ping(&self) -> Result<()> {
        // The pool asks the server before it returns a connection.
        self.connection().await?;
        Ok(())
    }

    fn connections(&self) -> Connections {
        let status = self.pool.status();
        Connections { open: status.size, idle: status.available }
    }

    async fn edge_counts(&self) -> Result<Vec<EdgeCount>> {
        let rows = sql("with latest (environment, project, revision) as (
                 select environment, project, max(revision) from snapshots
                 group by environment, project)
             select v.[key] as environment, count(e.instance_id) as online,
                 isnull(sum(e.behind), 0) as behind
             from environments v left join (
                 select environment, instance_id, iif(exists (
                     select 1 from latest l where l.environment = i.environment
                         and isnull(try_cast(json_value(i.revisions,
                             concat('$.\"', l.project, '\"')) as bigint), -1) <> l.revision),
                     1, 0) as behind
                 from edges i where seen_at > dateadd(second, -30, sysutcdatetime())) e
                 on e.environment = v.[key]
             group by v.[key] order by v.[key]");
        rows.all(&mut self.connection().await?).await
    }
}
