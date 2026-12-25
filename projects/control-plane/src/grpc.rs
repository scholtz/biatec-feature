//! Synchronisation with edges.

use std::sync::Arc;

use biatec_proto::sync::sync_service_server::SyncService;
use biatec_proto::sync::{
    ReportEventsRequest, ReportEventsResponse, ReportStatusRequest, ReportStatusResponse,
    WatchRequest,
};
use biatec_proto::watch::{self, WatchStream};
use biatec_proto::{auth, sha256};
use serde_json::json;
use sqlx::PgPool;
use tonic::{Request, Response, Status};
use tracing::{error, info, warn};
use uuid::Uuid;

use crate::hub::Hub;
use crate::limits::EVENTS_PER_DAY;

pub struct SyncApi {
    pub db: PgPool,
    pub hub: Arc<Hub>,
}

fn failed(error: sqlx::Error) -> Status {
    // Class 22 are data errors, for example a NUL character in a text. The edge
    // drops such a batch. It would send it forever after any other error.
    let code = error.as_database_error().and_then(|e| e.code());
    if code.is_some_and(|code| code.starts_with("22")) {
        warn!(%error, "edge sent unusable data");
        return Status::invalid_argument("unusable data");
    }
    error!(%error, "edge request failed");
    Status::unavailable("database error")
}

fn unzip3<T, A, B, C>(items: Vec<T>, f: impl Fn(T) -> (A, B, C)) -> (Vec<A>, Vec<B>, Vec<C>) {
    let mut out = (vec![], vec![], vec![]);
    for (a, b, c) in items.into_iter().map(f) {
        out.0.push(a);
        out.1.push(b);
        out.2.push(c);
    }
    out
}

impl SyncApi {
    /// Returns the key hash and the environment.
    fn authorize<T>(&self, request: &Request<T>) -> Result<(Vec<u8>, String), Status> {
        let hash = auth::bearer(request.metadata()).map(sha256).unwrap_or_default();
        match self.hub.environment_of(&hash) {
            Some(environment) => Ok((hash, environment)),
            None => Err(Status::unauthenticated("invalid edge key")),
        }
    }
}

#[tonic::async_trait]
impl SyncService for SyncApi {
    type WatchStream = WatchStream;

    async fn watch(&self, request: Request<WatchRequest>) -> Result<Response<WatchStream>, Status> {
        let (hash, environment) = self.authorize(&request)?;
        let request = request.into_inner();
        info!(environment, instance = request.instance_id, "edge connected");
        let hub = self.hub.clone();
        let current = move || {
            // Checked after every change, so revoked keys lose access.
            let state = match hub.environment_of(&hash) {
                Some(_) => {
                    let snapshots = hub.snapshots(&environment);
                    let projects = Some(snapshots.iter().map(|s| s.project.clone()).collect());
                    Ok(watch::Current { snapshots, projects, complete: true })
                }
                None => Err(Status::unauthenticated("the edge key was revoked")),
            };
            std::future::ready(state)
        };
        Ok(Response::new(watch::serve(request, self.hub.changes(), current)))
    }

    async fn report_events(
        &self,
        request: Request<ReportEventsRequest>,
    ) -> Result<Response<ReportEventsResponse>, Status> {
        let (_, environment) = self.authorize(&request)?;
        let request = request.into_inner();
        let batch: Uuid = request
            .batch_id
            .parse()
            .map_err(|_| Status::invalid_argument("batch_id is not a UUID"))?;
        let mut tx = self.db.begin().await.map_err(failed)?;
        let first =
            sqlx::query("insert into event_batches (id) values ($1) on conflict do nothing")
                .bind(batch)
                .execute(&mut *tx)
                .await
                .map_err(failed)?;
        if first.rows_affected() == 0 {
            return Ok(Response::new(ReportEventsResponse {}));
        }

        // The deletion of a project takes its row first, and then those below.
        let mut named: Vec<&str> = request.metrics.iter().map(|m| m.project.as_str()).collect();
        named.extend(request.evaluations.iter().map(|e| e.project.as_str()));
        named.sort_unstable();
        named.dedup();
        let mut running: Vec<&str> =
            request.exposures.iter().map(|e| e.experiment_id.as_str()).collect();
        running.sort_unstable();
        running.dedup();
        sqlx::query(
            "select 1 from projects where key = any($1)
                 or key in (select project from experiments where id::text = any($2))
             order by key for key share",
        )
        .bind(named)
        .bind(&running)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;

        // Counted twice below. Locking the rows of all projects in one order first
        // keeps the reports of two edges from waiting for each other.
        let mentioned: Vec<&str> = request.metrics.iter().map(|m| m.project.as_str()).collect();
        sqlx::query(
            "insert into stored_events as q (project, day, count)
             select key, current_date, 0 from projects
             where organization <> 'default' and (key = any($1)
                 or key in (select project from experiments where id::text = any($2)))
             order by key
             on conflict (project, day) do update set count = q.count",
        )
        .bind(mentioned)
        .bind(running)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;

        let times: Vec<i64> = request.exposures.iter().map(|e| e.timestamp_ms).collect();
        let (experiments, units, variants) =
            unzip3(request.exposures, |e| (e.experiment_id, e.unit, e.variant));
        // A batch may show one unit two variants, hence the grouping.
        sqlx::query(
            "with incoming as (
             select e.id, e.project, i.unit, (array_agg(i.variant order by i.at))[1] as variant,
                    count(distinct i.variant) > 1 as multiple,
                    to_timestamp(min(i.at) / 1000.0) as first_at,
                    exists (select 1 from exposures
                            where experiment = e.id and unit = i.unit) as known
             from unnest($1::text[], $2::text[], $3::text[], $4::bigint[])
                  as i (experiment, unit, variant, at)
             join experiments e on e.id::text = i.experiment
                  and e.environment = $5 and e.status = 'running'
                  and e.allocation ? i.variant
             group by e.id, i.unit),
             -- Edges repeat what is stored already. Only new units need room.
             numbered as (
             select *, row_number() over (partition by project, known) as number from incoming),
             stored as (
             insert into exposures as x (experiment, unit, variant, multiple, first_at)
             select i.id, i.unit, i.variant, i.multiple, i.first_at
             from numbered i join projects p on p.key = i.project
             left join stored_events q on q.project = i.project and q.day = current_date
             where p.organization = 'default' or i.known
                or i.number + coalesce(q.count, 0) <= $6
             order by i.id, i.unit
             on conflict (experiment, unit) do update
             set multiple = x.multiple or excluded.multiple or x.variant <> excluded.variant,
                 first_at = least(x.first_at, excluded.first_at)
             -- Only new rows count.
             returning experiment, xmax = 0 as added)
             insert into stored_events as q (project, day, count)
             select e.project, current_date, count(*)
             from stored s join experiments e on e.id = s.experiment
             join projects p on p.key = e.project
             where s.added and p.organization <> 'default'
             group by 1 order by 1
             on conflict (project, day) do update set count = q.count + excluded.count",
        )
        .bind(experiments)
        .bind(units)
        .bind(variants)
        .bind(times)
        .bind(&environment)
        .bind(EVENTS_PER_DAY)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;

        let times: Vec<i64> = request.metrics.iter().map(|m| m.timestamp_ms).collect();
        let values: Vec<f64> = request.metrics.iter().map(|m| m.value).collect();
        let (projects, names, units) = unzip3(request.metrics, |m| (m.project, m.name, m.unit));
        // Events that no running experiment uses are not stored.
        sqlx::query(
            "with incoming as (
             select i.*, row_number() over (partition by i.project order by i.at) as number
             from unnest($1::text[], $2::text[], $3::text[], $4::float8[], $5::bigint[])
                  as i (project, name, unit, value, at)
             where exists (
                 select 1 from experiments e, jsonb_array_elements(e.metrics) m
                 where e.project = i.project and e.environment = $6 and e.status = 'running'
                   and m ->> 'event' = i.name)),
             stored as (
             insert into metric_events (project, environment, name, unit, value, at)
             select i.project, $6, i.name, i.unit, i.value, to_timestamp(i.at / 1000.0)
             from incoming i join projects p on p.key = i.project
             left join stored_events q on q.project = i.project and q.day = current_date
             where p.organization = 'default' or i.number + coalesce(q.count, 0) <= $7
             returning project)
             insert into stored_events as q (project, day, count)
             select s.project, current_date, count(*)
             from stored s join projects p on p.key = s.project
             where p.organization <> 'default'
             group by 1 order by 1
             on conflict (project, day) do update set count = q.count + excluded.count",
        )
        .bind(projects)
        .bind(names)
        .bind(units)
        .bind(values)
        .bind(times)
        .bind(&environment)
        .bind(EVENTS_PER_DAY)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;

        let counts: Vec<i64> = request.evaluations.iter().map(|e| e.count as i64).collect();
        let (projects, flags, variants) =
            unzip3(request.evaluations, |e| (e.project, e.flag_key, e.variant));
        sqlx::query(
            "insert into usage as u (project, environment, flag, variant, day, count)
             select i.project, $5, i.flag, i.variant, current_date, sum(i.count)
             from unnest($1::text[], $2::text[], $3::text[], $4::bigint[])
                  as i (project, flag, variant, count)
             join projects p on p.key = i.project
             group by 1, 3, 4
             order by 1, 3, 4
             on conflict (project, environment, flag, day, variant)
             do update set count = u.count + excluded.count",
        )
        .bind(projects)
        .bind(flags)
        .bind(variants)
        .bind(counts)
        .bind(&environment)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        tx.commit().await.map_err(failed)?;
        Ok(Response::new(ReportEventsResponse {}))
    }

    async fn report_status(
        &self,
        request: Request<ReportStatusRequest>,
    ) -> Result<Response<ReportStatusResponse>, Status> {
        let (_, environment) = self.authorize(&request)?;
        let status = request.into_inner();
        sqlx::query(
            "insert into edges (environment, instance_id, version, revisions, last_error)
             values ($1, $2, $3, $4, $5)
             on conflict (environment, instance_id) do update
             set version = excluded.version, revisions = excluded.revisions,
                 last_error = excluded.last_error, seen_at = now()",
        )
        .bind(environment)
        .bind(status.instance_id.chars().take(200).collect::<String>())
        .bind(status.version)
        .bind(json!(status.revisions))
        .bind(status.last_error)
        .execute(&self.db)
        .await
        .map_err(failed)?;
        Ok(Response::new(ReportStatusResponse {}))
    }
}
