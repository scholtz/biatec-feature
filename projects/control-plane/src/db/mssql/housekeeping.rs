use async_trait::async_trait;
use uuid::Uuid;

use super::connection::Connection;
use super::statement::Statement;
use super::{Session, SqlServer, sql};
use crate::db::{Housekeeping, Outdated, People, Result};

/// Rows that a statement deletes at most. With more than 5000 locks, it would lock the
/// whole table.
const PART: u64 = 2_000;

impl SqlServer {
    /// For work that can also be done later. When it and a request wait for each other, the
    /// server ends this one.
    async fn background(&self) -> Result<Connection> {
        let mut db = self.connection().await?;
        db.patient = true;
        sql("set deadlock_priority low").run(&mut db).await?;
        Ok(db)
    }

    async fn background_session(&self) -> Result<Session> {
        let mut db = self.background().await?;
        db.begin().await?;
        Ok(Session { db, today: String::new() })
    }

    /// Repeats the statement as long as there is more.
    pub(super) async fn remove_all(&self, query: impl Fn() -> Statement) -> Result<u64> {
        let db = &mut self.background().await?;
        let mut removed = 0;
        loop {
            let part = query().run(db).await?;
            removed += part;
            if part < PART {
                return Ok(removed);
            }
        }
    }
}

/// Nobody can get a role meanwhile.
async fn remove_person(session: &mut Session, person: Uuid, days: i32) -> Result<u64> {
    session.claim_person(person).await?;
    let unused = sql("select id from users u where id = @P1 and disabled = 0
             and coalesce(last_login_at, created_at) < dateadd(day, -@P2, sysutcdatetime())
             and not exists (select 1 from organization_roles where user_id = u.id)");
    let unused = unused.bind(person).bind(days).optional::<Uuid>(&mut session.db).await?;
    if unused.is_none() {
        return Ok(0);
    }
    session.end_sessions_of(person).await?;
    let query = sql("update organizations set created_by = null where created_by = @P1");
    query.bind(person).run(&mut session.db).await?;
    sql("delete from users where id = @P1").bind(person).run(&mut session.db).await
}

// The locks of a delete with a join could stop others. So these read first whose rows may be
// removed.
impl SqlServer {
    async fn remove_metrics(&self, days: i32) -> Result<u64> {
        let projects = sql("select [key] from projects where organization <> 'default'");
        let projects: Vec<String> = projects.all(&mut self.connection().await?).await?;
        let mut removed = 0;
        for project in &projects {
            let query = || {
                let query = sql("delete top (2000) from metric_events
                     where project = @P1 and at < dateadd(day, -@P2, sysutcdatetime())");
                query.bind(project).bind(days)
            };
            removed += self.remove_all(query).await?;
        }
        Ok(removed)
    }

    async fn remove_exposures(&self, days: i32) -> Result<u64> {
        let experiments = sql("select e.id from experiments e
             join projects p on p.[key] = e.project where p.organization <> 'default'");
        let experiments: Vec<Uuid> = experiments.all(&mut self.connection().await?).await?;
        let mut removed = 0;
        for experiment in experiments {
            let query = || {
                let query = sql("delete top (2000) from exposures where experiment = @P1
                         and first_at < dateadd(day, -@P2, sysutcdatetime())");
                query.bind(experiment).bind(days)
            };
            removed += self.remove_all(query).await?;
        }
        Ok(removed)
    }

    async fn remove_operator_log(&self, days: i32) -> Result<u64> {
        let ids = sql("select top (1000) id from audit where organization = 'default'
                 and action in ('organization.create', 'organization.delete')
                 and at < dateadd(day, -@P1, sysutcdatetime())");
        let ids: Vec<i64> = ids.bind(days).all(&mut self.connection().await?).await?;
        if ids.is_empty() {
            return Ok(0);
        }
        let mut session = self.background_session().await?;
        // A trigger refuses to delete audit entries without this.
        sql("insert into erasing (organization) values ('default')").run(&mut session.db).await?;
        let mut removed = 0;
        for id in ids {
            removed +=
                sql("delete from audit where id = @P1").bind(id).run(&mut session.db).await?;
        }
        sql("delete from erasing where organization = 'default'").run(&mut session.db).await?;
        session.db.commit().await?;
        Ok(removed)
    }

    async fn remove_people(&self, days: i32) -> Result<u64> {
        let people = sql("select id from users u where provider = 'github' and disabled = 0
                 and coalesce(last_login_at, created_at) < dateadd(day, -@P1, sysutcdatetime())
                 and not exists (select 1 from organization_roles where user_id = u.id)");
        let people: Vec<Uuid> = people.bind(days).all(&mut self.connection().await?).await?;
        let mut removed = 0;
        for person in people {
            let mut session = self.background_session().await?;
            removed += remove_person(&mut session, person, days).await?;
            session.db.commit().await?;
        }
        Ok(removed)
    }
}

#[async_trait]
impl Housekeeping for SqlServer {
    async fn remove(&self, outdated: Outdated) -> Result<u64> {
        let days = outdated.days();
        let query = match outdated {
            Outdated::OperatorLog => return self.remove_operator_log(days).await,
            Outdated::Sessions => {
                "delete top (2000) from sessions
                 where expires_at < dateadd(day, -@P1, sysutcdatetime())"
            }
            Outdated::Flows => {
                "delete top (2000) from oidc_flows
                 where expires_at < dateadd(day, -@P1, sysutcdatetime())"
            }
            Outdated::SignInFailures => {
                "delete top (2000) from login_failures
                 where at < dateadd(day, -@P1, sysutcdatetime())"
            }
            Outdated::EventBatches => {
                "delete top (2000) from event_batches
                 where at < dateadd(day, -@P1, sysutcdatetime())"
            }
            Outdated::Edges => {
                "delete top (2000) from edges
                 where seen_at < dateadd(day, -@P1, sysutcdatetime())"
            }
            Outdated::Usage => {
                "delete top (2000) from usage
                 where day < dateadd(day, -@P1, cast(sysutcdatetime() as date))"
            }
            Outdated::Requests => {
                "delete top (2000) from api_requests
                 where day < dateadd(day, -@P1, cast(sysutcdatetime() as date))"
            }
            Outdated::Invitations => {
                "delete top (2000) from invitations
                 where expires_at < dateadd(day, -@P1, sysutcdatetime())"
            }
            Outdated::Schedules => {
                "delete top (2000) from scheduled_changes
                 where status <> 'waiting' and resolved_at < dateadd(day, -@P1, sysutcdatetime())"
            }
            Outdated::Deliveries => {
                "delete top (2000) from webhook_deliveries
                 where created_at < dateadd(day, -@P1, sysutcdatetime())"
            }
            Outdated::EventCounts => {
                "delete top (2000) from stored_events
                 where day < dateadd(day, -@P1, cast(sysutcdatetime() as date))"
            }
            Outdated::Metrics => return self.remove_metrics(days).await,
            Outdated::Exposures => return self.remove_exposures(days).await,
            Outdated::People => return self.remove_people(days).await,
            Outdated::Erasures => {
                // Every replica has heard of these long ago.
                self.remove_all(|| {
                    sql("delete top (2000) from signals
                         where at < dateadd(hour, -1, sysutcdatetime())")
                })
                .await?;
                "delete top (2000) from erasures
                 where at < dateadd(day, -@P1, sysutcdatetime())"
            }
        };
        self.remove_all(|| sql(query).bind(days)).await
    }

    async fn erase_metrics(&self, limit: i64) -> Result<u64> {
        let mut erased = 0;
        let mut db = self.background().await?;
        // Whoever stores events keeps the project and the environment, so there are none that
        // are newer than the note. Those are of a new one with the same key.
        for (gone, query) in [
            (
                "select distinct project from erasures where project is not null",
                "delete top (@P2) from metric_events where project = @P1
                     and stored_at <= (select max(at) from erasures where project = @P1)",
            ),
            (
                "select distinct environment from erasures where environment is not null",
                "delete top (@P2) from metric_events where environment = @P1
                     and stored_at <= (select max(at) from erasures where environment = @P1)",
            ),
        ] {
            for key in sql(gone).all::<String>(&mut db).await? {
                let query = sql(query).bind(&key).bind(limit.saturating_sub_unsigned(erased));
                erased += query.run(&mut db).await?;
            }
        }
        // `insert_environment` deletes what is left.
        let gone = sql("select distinct environment from erasures e where environment is not null
             and not exists (select 1 from environments where [key] = e.environment)");
        let gone: Vec<String> = gone.all(&mut db).await?;
        drop(db);
        for environment in gone {
            let mut session = self.background_session().await?;
            session.lock_usage(&environment).await?;
            let query = sql("delete top (@P2) from usage where environment = @P1
                     and not exists (select 1 from environments where [key] = @P1)");
            let query = query.bind(&environment).bind(limit.saturating_sub_unsigned(erased));
            erased += query.run(&mut session.db).await?;
            session.db.commit().await?;
        }
        Ok(erased)
    }

    async fn erase_exposures(&self, limit: i64) -> Result<u64> {
        let db = &mut self.background().await?;
        let gone = sql("select distinct experiment from erasures where experiment is not null");
        let mut erased = 0;
        for experiment in gone.all::<Uuid>(db).await? {
            let query = sql("delete top (@P2) from exposures where experiment = @P1");
            let left = limit.saturating_sub_unsigned(erased);
            erased += query.bind(experiment).bind(left).run(db).await?;
        }
        Ok(erased)
    }

    async fn project_keys(&self) -> Result<Vec<String>> {
        let rows = sql("select [key] from projects order by [key]");
        rows.all(&mut self.connection().await?).await
    }
}
