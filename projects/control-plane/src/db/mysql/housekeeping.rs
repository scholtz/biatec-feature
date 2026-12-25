use async_trait::async_trait;
use uuid::Uuid;

use super::MySql;
use crate::db::{Housekeeping, Outdated, Result};

#[async_trait]
impl Housekeeping for MySql {
    async fn remove(&self, outdated: Outdated) -> Result<u64> {
        let query = match outdated {
            Outdated::Sessions => "delete from sessions where expires_at < now(6) - interval ? day",
            Outdated::Flows => "delete from oidc_flows where expires_at < now(6) - interval ? day",
            Outdated::SignInFailures => {
                "delete from login_failures where at < now(6) - interval ? day"
            }
            Outdated::EventBatches => {
                "delete from event_batches where at < now(6) - interval ? day"
            }
            Outdated::Edges => "delete from edges where seen_at < now(6) - interval ? day",
            Outdated::Usage => "delete from `usage` where day < current_date - interval ? day",
            Outdated::Invitations => {
                "delete from invitations where expires_at < now(6) - interval ? day"
            }
            Outdated::EventCounts => {
                "delete from stored_events where day < current_date - interval ? day"
            }
            Outdated::Metrics => {
                "delete m from metric_events m join projects p on p.`key` = m.project
                 where p.organization <> 'default'
                   and m.at < now(6) - interval ? day"
            }
            Outdated::Exposures => {
                "delete x from exposures x join experiments e on e.id = x.experiment
                     join projects p on p.`key` = e.project
                 where p.organization <> 'default'
                   and x.first_at < now(6) - interval ? day"
            }
            Outdated::People => {
                "delete from users u where provider = 'github' and not disabled
                   and coalesce(last_login_at, created_at) < now(6) - interval ? day
                   and not exists (select 1 from organization_roles where user_id = u.id)"
            }
            Outdated::Erasures => "delete from erasures where at < now(6) - interval ? day",
        };
        if outdated == Outdated::Erasures {
            // Every replica has heard of these long ago.
            let signals = "delete from signals where at < now(6) - interval 1 hour";
            sqlx::query(signals).execute(&self.pool).await?;
        }
        let removed = sqlx::query(query).bind(outdated.days()).execute(&self.pool).await?;
        Ok(removed.rows_affected())
    }

    // MySQL would read the whole table to find the rows of several projects or experiments
    // with a limit, so there is one statement for each.

    async fn erase_metrics(&self, limit: i64) -> Result<u64> {
        let gone = "select distinct project from erasures where project is not null";
        let gone: Vec<String> = sqlx::query_scalar(gone).fetch_all(&self.pool).await?;
        let mut erased = 0;
        for project in gone {
            let query = sqlx::query(
                "delete from metric_events where project = ?
                     and (stored_at <= (select max(at) from erasures where project = ?)
                          or not exists (select 1 from projects where `key` = ?))
                 limit ?",
            );
            let query = query.bind(&project).bind(&project).bind(&project);
            let query = query.bind(limit.saturating_sub_unsigned(erased));
            erased += query.execute(&self.pool).await?.rows_affected();
        }
        Ok(erased)
    }

    async fn erase_exposures(&self, limit: i64) -> Result<u64> {
        let gone = "select distinct experiment from erasures where experiment is not null";
        let gone: Vec<Uuid> = sqlx::query_scalar(gone).fetch_all(&self.pool).await?;
        let mut erased = 0;
        for experiment in gone {
            let query = sqlx::query("delete from exposures where experiment = ? limit ?");
            let query = query.bind(experiment).bind(limit.saturating_sub_unsigned(erased));
            erased += query.execute(&self.pool).await?.rows_affected();
        }
        Ok(erased)
    }

    async fn project_keys(&self) -> Result<Vec<String>> {
        let rows = sqlx::query_scalar("select `key` from projects order by `key`");
        Ok(rows.fetch_all(&self.pool).await?)
    }
}
