use async_trait::async_trait;

use super::Postgres;
use crate::db::{DayCount, Metering, Result};

#[async_trait]
impl Metering for Postgres {
    async fn evaluations(&self, organization: &str, days: i64) -> Result<Vec<DayCount>> {
        let rows = sqlx::query_as(
            "select u.day::text as day, sum(u.count)::bigint as count
             from usage u join projects p on p.key = u.project
             where p.organization = $1 and u.day > current_date - $2::int
             group by u.day order by u.day",
        );
        Ok(rows.bind(organization).bind(days as i32).fetch_all(&self.pool).await?)
    }

    async fn requests(&self, organization: &str, days: i64) -> Result<Vec<DayCount>> {
        let rows = sqlx::query_as(
            "select day::text as day, sum(count)::bigint as count from api_requests
             where organization = $1 and day > current_date - $2::int
             group by day order by day",
        );
        Ok(rows.bind(organization).bind(days as i32).fetch_all(&self.pool).await?)
    }

    async fn entries(
        &self,
        organization: &str,
        days: i64,
        quota: Option<&str>,
    ) -> Result<Vec<DayCount>> {
        let rows = sqlx::query_as(
            "select (at at time zone 'utc')::date::text as day, count(*)::bigint as count
             from audit
             where organization = $1 and at > now() - make_interval(days => $2::int)
                 and ($3::text is null or quota = $3)
             group by 1 order by 1",
        );
        Ok(rows.bind(organization).bind(days as i32).bind(quota).fetch_all(&self.pool).await?)
    }
}
