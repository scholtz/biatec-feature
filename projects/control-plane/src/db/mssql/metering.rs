use async_trait::async_trait;

use super::statement::Text;
use super::{SqlServer, sql};
use crate::db::{DayCount, Metering, Result};

#[async_trait]
impl Metering for SqlServer {
    async fn evaluations(&self, organization: &str, days: i64) -> Result<Vec<DayCount>> {
        let rows = sql(
            "select convert(nchar(10), u.day, 23) as day, cast(sum(u.count) as bigint) as count
             from usage u join projects p on p.[key] = u.project
             where p.organization = @P1
                 and u.day > dateadd(day, -@P2, cast(sysutcdatetime() as date))
             group by u.day order by u.day",
        );
        rows.bind(organization).bind(days).all(&mut self.connection().await?).await
    }

    async fn requests(&self, organization: &str, days: i64) -> Result<Vec<DayCount>> {
        let rows = sql("select convert(nchar(10), day, 23) as day,
                 cast(sum(count) as bigint) as count
             from api_requests
             where organization = @P1
                 and day > dateadd(day, -@P2, cast(sysutcdatetime() as date))
             group by day order by day");
        rows.bind(organization).bind(days).all(&mut self.connection().await?).await
    }

    async fn entries(
        &self,
        organization: &str,
        days: i64,
        quota: Option<&str>,
    ) -> Result<Vec<DayCount>> {
        let rows = sql("select convert(nchar(10), cast(at as date), 23) as day,
                 cast(count(*) as bigint) as count
             from audit
             where organization = @P1 and at > dateadd(day, -@P2, sysutcdatetime())
                 and (@P3 is null or quota = @P3)
             group by cast(at as date) order by cast(at as date)");
        let rows = rows.bind(organization).bind(days).bind(quota.map(Text));
        rows.all(&mut self.connection().await?).await
    }
}
