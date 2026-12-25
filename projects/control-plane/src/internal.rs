//! Probes and metrics, on a port that is not exposed publicly.

use std::fmt::Write;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use axum::routing::get;

use crate::db::{Connections, Monitoring};

/// An answer that takes longer is as bad as none.
const TIME: Duration = Duration::from_secs(2);

pub fn router(database: Arc<dyn Monitoring>) -> Router {
    let ready = database.clone();
    Router::new()
        .route("/livez", get(|| async { "ok" }))
        .route(
            "/readyz",
            get(move || async move {
                match tokio::time::timeout(TIME, ready.ping()).await {
                    Ok(Ok(_)) => (StatusCode::OK, "ready"),
                    _ => (StatusCode::SERVICE_UNAVAILABLE, "database is not available"),
                }
            }),
        )
        .route("/metrics", get(move || async move { metrics(&*database).await }))
}

/// Edge numbers come from the database, so every replica reports the same.
async fn metrics(database: &dyn Monitoring) -> String {
    let Connections { open, idle } = database.connections();
    let mut out = format!(
        "# TYPE biatec_control_plane_database_connections gauge\n\
         biatec_control_plane_database_connections{{state=\"open\"}} {open}\n\
         biatec_control_plane_database_connections{{state=\"idle\"}} {idle}\n"
    );
    let edges = tokio::time::timeout(TIME, database.edge_counts()).await;
    let up = u8::from(matches!(edges, Ok(Ok(_))));
    let _ = write!(
        out,
        "# TYPE biatec_control_plane_database_up gauge\nbiatec_control_plane_database_up {up}\n"
    );
    if let Ok(Ok(rows)) = edges {
        out.push_str("# TYPE biatec_control_plane_edges gauge\n");
        for edges in rows {
            let environment = edges.environment;
            let current = edges.online - edges.behind;
            for (state, count) in [("current", current), ("behind", edges.behind)] {
                let _ = writeln!(
                    out,
                    "biatec_control_plane_edges{{environment=\"{environment}\",state=\"{state}\"}} {count}"
                );
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;

    use super::*;
    use crate::db::{EdgeCount, Error, Result};

    enum Database {
        Works,
        Fails,
        Hangs,
    }

    impl Database {
        async fn answer<T>(&self, value: T) -> Result<T> {
            match self {
                Self::Works => Ok(value),
                Self::Fails => Err(Error::Unavailable("down".into())),
                Self::Hangs => std::future::pending().await,
            }
        }
    }

    #[async_trait]
    impl Monitoring for Database {
        async fn ping(&self) -> Result<()> {
            self.answer(()).await
        }

        fn connections(&self) -> Connections {
            Connections { open: 5, idle: 3 }
        }

        async fn edge_counts(&self) -> Result<Vec<EdgeCount>> {
            let edges = EdgeCount { environment: "production".into(), online: 3, behind: 1 };
            self.answer(vec![edges]).await
        }
    }

    #[tokio::test(start_paused = true)]
    async fn numbers_come_also_without_a_database() {
        let text = metrics(&Database::Works).await;
        for line in [
            "biatec_control_plane_database_connections{state=\"idle\"} 3",
            "biatec_control_plane_database_up 1",
            "biatec_control_plane_edges{environment=\"production\",state=\"current\"} 2",
            "biatec_control_plane_edges{environment=\"production\",state=\"behind\"} 1",
        ] {
            assert!(text.contains(line), "{line} is missing in\n{text}");
        }
        for database in [Database::Fails, Database::Hangs] {
            let text = metrics(&database).await;
            assert!(text.contains("database_up 0") && !text.contains("_edges"), "{text}");
        }
    }
}
