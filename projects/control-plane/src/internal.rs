//! Probes and metrics, on a port that is not exposed publicly.

use std::fmt::Write;
use std::time::Duration;

use crate::db::{self, Db};
use axum::Router;
use axum::http::StatusCode;
use axum::routing::get;

pub fn router(db: Db) -> Router {
    let ready = db.clone();
    Router::new()
        .route("/livez", get(|| async { "ok" }))
        .route(
            "/readyz",
            get(move || async move {
                let query = db::query("select 1").execute(&ready);
                match tokio::time::timeout(Duration::from_secs(2), query).await {
                    Ok(Ok(_)) => (StatusCode::OK, "ready"),
                    _ => (StatusCode::SERVICE_UNAVAILABLE, "database is not available"),
                }
            }),
        )
        .route("/metrics", get(move || async move { metrics(&db).await }))
}

/// Edge numbers come from the database, so every replica reports the same.
async fn metrics(db: &Db) -> String {
    let (total, idle) = db.connections();
    let mut out = format!(
        "# TYPE biatec_control_plane_database_connections gauge\n\
         biatec_control_plane_database_connections{{state=\"open\"}} {total}\n\
         biatec_control_plane_database_connections{{state=\"idle\"}} {idle}\n"
    );
    let query = db::query_as::<(String, i64, i64)>(
        "select v.key, count(e.instance_id),
                count(e.instance_id) filter (where exists (
                    select 1 from snapshots s where s.environment = v.key
                    group by s.project
                    having max(s.revision) is distinct from (e.revisions->>s.project)::bigint))
         from environments v
         left join edges e on e.environment = v.key and e.seen_at > now() - interval '30 seconds'
         group by v.key order by v.key",
    )
    .fetch_all(db);
    let edges = tokio::time::timeout(Duration::from_secs(2), query).await;
    let up = u8::from(matches!(edges, Ok(Ok(_))));
    let _ = write!(
        out,
        "# TYPE biatec_control_plane_database_up gauge\nbiatec_control_plane_database_up {up}\n"
    );
    if let Ok(Ok(rows)) = edges {
        out.push_str("# TYPE biatec_control_plane_edges gauge\n");
        for (environment, online, behind) in rows {
            for (state, count) in [("current", online - behind), ("behind", behind)] {
                let _ = writeln!(
                    out,
                    "biatec_control_plane_edges{{environment=\"{environment}\",state=\"{state}\"}} {count}"
                );
            }
        }
    }
    out
}
