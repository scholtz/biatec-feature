//! Where an edge gets its state from, and where its reports go.

use std::sync::Arc;

use async_trait::async_trait;
use biatec_proto::sync::watch_response::Message;
use biatec_proto::sync::{ReportEventsRequest, ReportStatusRequest, WatchRequest};
use futures::stream::BoxStream;

#[derive(Debug)]
pub enum Error {
    /// The same request will never be accepted.
    Refused(String),
    /// Another time it may work.
    Failed(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Self::Refused(reason) | Self::Failed(reason)) = self;
        f.write_str(reason)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// The control plane, a parent edge or a peer. The caller limits the time that everything
/// here may take.
#[async_trait]
pub trait Source: Send + Sync {
    /// First everything that the edge does not have, then every change.
    async fn watch(&self, request: WatchRequest) -> Result<BoxStream<'static, Result<Message>>>;

    async fn report_events(&self, batch: ReportEventsRequest) -> Result<()>;

    async fn report_status(&self, status: ReportStatusRequest) -> Result<()>;
}

/// Finds the other replicas of this edge.
#[async_trait]
pub trait Peers: Send + Sync {
    /// With their addresses, for the log.
    async fn find(&self) -> Vec<(String, Arc<dyn Source>)>;
}

#[cfg(test)]
pub mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use futures::StreamExt;
    use futures::stream::{iter, pending};

    use super::*;

    /// What the next call gets. After the last one, nothing answers any more.
    #[derive(Default)]
    pub struct Script {
        /// The messages of one connection. It goes silent after them.
        pub watches: Mutex<VecDeque<Result<Vec<Message>>>>,
        pub answers: Mutex<VecDeque<Result<()>>>,
        pub events: Mutex<Vec<ReportEventsRequest>>,
    }

    #[async_trait]
    impl Source for Script {
        async fn watch(&self, _: WatchRequest) -> Result<BoxStream<'static, Result<Message>>> {
            let next = self.watches.lock().unwrap().pop_front();
            let messages = match next {
                Some(messages) => messages?,
                None => std::future::pending().await,
            };
            Ok(iter(messages).map(Ok).chain(pending()).boxed())
        }

        async fn report_events(&self, batch: ReportEventsRequest) -> Result<()> {
            self.events.lock().unwrap().push(batch);
            let next = self.answers.lock().unwrap().pop_front();
            match next {
                Some(answer) => answer,
                None => std::future::pending().await,
            }
        }

        async fn report_status(&self, _: ReportStatusRequest) -> Result<()> {
            Ok(())
        }
    }
}
