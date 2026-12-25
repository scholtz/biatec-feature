//! Synchronisation with edges.

use std::sync::Arc;

use biatec_proto::sync::sync_service_server::SyncService;
use biatec_proto::sync::{
    ReportEventsRequest, ReportEventsResponse, ReportStatusRequest, ReportStatusResponse,
    WatchRequest,
};
use biatec_proto::watch::{self, WatchStream};
use biatec_proto::{auth, sha256};
use tonic::{Request, Response, Status};
use tracing::{error, info, warn};
use uuid::Uuid;

use crate::db::{self, EdgeStatus, Telemetry};
use crate::events;
use crate::hub::Hub;

pub struct SyncApi {
    pub telemetry: Arc<dyn Telemetry>,
    pub hub: Arc<Hub>,
}

fn failed(error: db::Error) -> Status {
    // The edge drops such a batch. It would send it forever after any other error.
    if matches!(error, db::Error::Data(_)) {
        warn!(%error, "edge sent unusable data");
        return Status::invalid_argument("unusable data");
    }
    error!(%error, "edge request failed");
    Status::unavailable("database error")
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
        events::store(&*self.telemetry, batch, &environment, request).await.map_err(failed)?;
        Ok(Response::new(ReportEventsResponse {}))
    }

    async fn report_status(
        &self,
        request: Request<ReportStatusRequest>,
    ) -> Result<Response<ReportStatusResponse>, Status> {
        let (_, environment) = self.authorize(&request)?;
        let status = request.into_inner();
        let status = EdgeStatus {
            environment,
            instance: status.instance_id.chars().take(200).collect(),
            version: status.version,
            revisions: status.revisions.into_iter().collect(),
            last_error: status.last_error,
        };
        self.telemetry.save_status(&status).await.map_err(failed)?;
        Ok(Response::new(ReportStatusResponse {}))
    }
}
