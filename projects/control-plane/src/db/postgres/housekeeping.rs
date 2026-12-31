use async_trait::async_trait;

use super::Postgres;
use crate::db::{Housekeeping, Outdated, Result};

impl Postgres {
    async fn remove_operator_log(&self, days: i32) -> Result<u64> {
        let mut tx = self.pool.begin().await?;
        // A trigger refuses to delete audit entries without this.
        sqlx::query("set local biatec.erase = 'on'").execute(&mut *tx).await?;
        let query = sqlx::query(
            "delete from audit where organization = 'default'
                 and action in ('organization.create', 'organization.delete')
                 and at < now() - make_interval(days => $1)",
        );
        let removed = query.bind(days).execute(&mut *tx).await?.rows_affected();
        tx.commit().await?;
        Ok(removed)
    }
}

#[async_trait]
impl Housekeeping for Postgres {
    async fn remove(&self, outdated: Outdated) -> Result<u64> {
        let query = match outdated {
            Outdated::OperatorLog => return self.remove_operator_log(outdated.days()).await,
            Outdated::Sessions => {
                "delete from sessions where expires_at < now() - make_interval(days => $1)"
            }
            Outdated::Flows => {
                "delete from oidc_flows where expires_at < now() - make_interval(days => $1)"
            }
            Outdated::SignInFailures => {
                "delete from login_failures where at < now() - make_interval(days => $1)"
            }
            Outdated::EventBatches => {
                "delete from event_batches where at < now() - make_interval(days => $1)"
            }
            Outdated::Edges => {
                "delete from edges where seen_at < now() - make_interval(days => $1)"
            }
            Outdated::Usage => "delete from usage where day < current_date - $1",
            Outdated::Requests => "delete from api_requests where day < current_date - $1",
            Outdated::Invitations => {
                "delete from invitations where expires_at < now() - make_interval(days => $1)"
            }
            Outdated::Schedules => {
                "delete from scheduled_changes
                 where status <> 'waiting' and resolved_at < now() - make_interval(days => $1)"
            }
            Outdated::Deliveries => {
                "delete from webhook_deliveries where created_at < now() - make_interval(days => $1)"
            }
            Outdated::EventCounts => "delete from stored_events where day < current_date - $1",
            Outdated::Metrics => {
                "delete from metric_events m using projects p
                 where p.key = m.project and p.organization <> 'default'
                   and m.at < now() - make_interval(days => $1)"
            }
            Outdated::Exposures => {
                "delete from exposures x using experiments e, projects p
                 where e.id = x.experiment and p.key = e.project and p.organization <> 'default'
                   and x.first_at < now() - make_interval(days => $1)"
            }
            Outdated::People => {
                "delete from users u where provider = 'github' and not disabled
                   and coalesce(last_login_at, created_at) < now() - make_interval(days => $1)
                   and not exists (select 1 from organization_roles where user_id = u.id)"
            }
            Outdated::Erasures => {
                "delete from erasures where at < now() - make_interval(days => $1)"
            }
        };
        let removed = sqlx::query(query).bind(outdated.days()).execute(&self.pool).await?;
        Ok(removed.rows_affected())
    }

    async fn erase_metrics(&self, limit: i64) -> Result<u64> {
        let erased = sqlx::query(
            "delete from metric_events where ctid = any(array(
                 select m.ctid from metric_events m
                 where m.project in (select project from erasures)
                   and (m.stored_at <= (select max(at) from erasures e where e.project = m.project)
                        or not exists (select 1 from projects where key = m.project))
                 limit $1))",
        );
        Ok(erased.bind(limit).execute(&self.pool).await?.rows_affected())
    }

    async fn erase_exposures(&self, limit: i64) -> Result<u64> {
        let erased = sqlx::query(
            "delete from exposures where ctid = any(array(
                 select x.ctid from exposures x
                 where x.experiment in (select experiment from erasures) limit $1))",
        );
        Ok(erased.bind(limit).execute(&self.pool).await?.rows_affected())
    }

    async fn project_keys(&self) -> Result<Vec<String>> {
        let rows = sqlx::query_scalar("select key from projects order by key");
        Ok(rows.fetch_all(&self.pool).await?)
    }
}
