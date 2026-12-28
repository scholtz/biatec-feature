use async_trait::async_trait;

use super::MySql;
use crate::db::{DayCount, Metering, Result};

#[async_trait]
impl Metering for MySql {
    async fn evaluations(&self, organization: &str, days: i64) -> Result<Vec<DayCount>> {
        let rows = sqlx::query_as(
            "select cast(u.day as char) as day, cast(sum(u.count) as signed) as count
             from `usage` u join projects p on p.`key` = u.project
             where p.organization = ? and u.day > current_date - interval ? day
             group by u.day order by u.day",
        );
        Ok(rows.bind(organization).bind(days).fetch_all(&self.pool).await?)
    }

    async fn requests(&self, organization: &str, days: i64) -> Result<Vec<DayCount>> {
        let rows = sqlx::query_as(
            "select cast(day as char) as day, cast(sum(count) as signed) as count
             from api_requests
             where organization = ? and day > current_date - interval ? day
             group by api_requests.day order by api_requests.day",
        );
        Ok(rows.bind(organization).bind(days).fetch_all(&self.pool).await?)
    }

    async fn entries(
        &self,
        organization: &str,
        days: i64,
        quota: Option<&str>,
    ) -> Result<Vec<DayCount>> {
        let rows = sqlx::query_as(
            "select day, count(*) as count from (
                 select cast(date(at) as char) as day from audit
                 where organization = ? and at > utc_timestamp(6) - interval ? day
                     and (? is null or quota = ?)
             ) entries group by day order by day",
        );
        let rows = rows.bind(organization).bind(days).bind(quota).bind(quota);
        Ok(rows.fetch_all(&self.pool).await?)
    }
}
