//! The edge as an upstream for its peers and for child edges.

use std::sync::Arc;

use biatec_proto::sync::sync_service_server::SyncService;
use biatec_proto::sync::{
    ReportEventsRequest, ReportEventsResponse, ReportStatusRequest, ReportStatusResponse,
    WatchRequest,
};
use biatec_proto::watch::{self, WatchStream};
use biatec_proto::{auth, sha256};
use tonic::{Request, Response, Status};

use crate::source::Source;
use crate::store::Store;

pub struct Relay {
    pub store: Arc<Store>,
    pub upstream: Arc<dyn Source>,
    /// Hash of this edge's own key. Peers and children share it.
    pub key_hash: Vec<u8>,
}

impl Relay {
    fn authorize<T>(&self, request: &Request<T>) -> Result<(), Status> {
        // Comparing hashes does not leak the key through timing.
        match auth::bearer(request.metadata()) {
            Some(key) if sha256(key) == self.key_hash => Ok(()),
            _ => Err(Status::unauthenticated("invalid edge key")),
        }
    }
}

#[tonic::async_trait]
impl SyncService for Relay {
    type WatchStream = WatchStream;

    async fn watch(&self, request: Request<WatchRequest>) -> Result<Response<WatchStream>, Status> {
        self.authorize(&request)?;
        if !self.store.is_ready() {
            return Err(Status::unavailable("no state yet"));
        }
        let store = self.store.clone();
        let current = move || {
            let state = store.state();
            let (projects, complete) = (state.known_projects(), state.is_complete());
            let snapshots = state.projects().map(|p| p.snapshot.clone()).collect();
            std::future::ready(Ok(watch::Current { snapshots, projects, complete }))
        };
        Ok(Response::new(watch::serve(request.into_inner(), self.store.changes(), current)))
    }

    async fn report_events(
        &self,
        request: Request<ReportEventsRequest>,
    ) -> Result<Response<ReportEventsResponse>, Status> {
        self.authorize(&request)?;
        self.upstream.report_events(request.into_inner()).await?;
        Ok(Response::new(ReportEventsResponse {}))
    }

    async fn report_status(
        &self,
        request: Request<ReportStatusRequest>,
    ) -> Result<Response<ReportStatusResponse>, Status> {
        self.authorize(&request)?;
        self.upstream.report_status(request.into_inner()).await?;
        Ok(Response::new(ReportStatusResponse {}))
    }
}
