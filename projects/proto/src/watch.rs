//! Server side of `SyncService.Watch`, shared by the control plane and edges.

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, watch};
use tokio_stream::wrappers::ReceiverStream;
use tonic::Status;

use crate::sync::watch_response::Message;
use crate::sync::{Heartbeat, Snapshot, SyncComplete, WatchRequest, WatchResponse};

pub const HEARTBEAT: Duration = Duration::from_secs(15);

/// All snapshots, and whether the sender knows that there are no others.
pub type Current = (Vec<Arc<Snapshot>>, bool);

pub type WatchStream = ReceiverStream<Result<WatchResponse, Status>>;

/// Streams differences between what the client holds and the current state.
///
/// `current` is called after every change signal.
/// Comparing complete states makes missed or merged signals harmless.
pub fn serve<F, Fut>(
    request: WatchRequest,
    mut changes: watch::Receiver<u64>,
    current: F,
) -> WatchStream
where
    F: Fn() -> Fut + Send + 'static,
    Fut: Future<Output = Result<Current, Status>> + Send,
{
    let (tx, rx) = mpsc::channel(8);
    tokio::spawn(async move {
        let mut held: HashMap<String, Vec<u8>> = request.held;
        let mut revisions: HashMap<String, u64> = request.held_revisions;
        let mut announced: Option<(BTreeSet<String>, bool)> = None;
        loop {
            changes.borrow_and_update();
            let (snapshots, complete) = match current().await {
                Ok(current) => current,
                Err(status) => {
                    let _ = tx.send(Err(status)).await;
                    return;
                }
            };
            let projects: BTreeSet<String> = snapshots.iter().map(|s| s.project.clone()).collect();
            for snapshot in snapshots {
                if snapshot.schema_version > request.max_schema_version
                    || (held.get(&snapshot.project) == Some(&snapshot.checksum)
                        // Older clients do not say which revision they hold.
                        && revisions.get(&snapshot.project).is_none_or(|r| *r == snapshot.revision))
                {
                    continue;
                }
                revisions.insert(snapshot.project.clone(), snapshot.revision);
                held.insert(snapshot.project.clone(), snapshot.checksum.clone());
                if send(&tx, Message::Snapshot(snapshot.as_ref().clone())).await.is_err() {
                    return;
                }
            }
            let state = (projects, complete);
            if announced.as_ref() != Some(&state) {
                let projects = &state.0;
                held.retain(|project, _| projects.contains(project));
                revisions.retain(|project, _| projects.contains(project));
                let names = projects.iter().cloned().collect();
                let message = SyncComplete { projects: names, incomplete: !complete };
                if send(&tx, Message::SyncComplete(message)).await.is_err() {
                    return;
                }
                announced = Some(state);
            }
            loop {
                tokio::select! {
                    changed = changes.changed() => match changed {
                        Ok(()) => break,
                        Err(_) => return,
                    },
                    () = tokio::time::sleep(HEARTBEAT) => {
                        if send(&tx, Message::Heartbeat(Heartbeat {})).await.is_err() {
                            return;
                        }
                    }
                    () = tx.closed() => return,
                }
            }
        }
    });
    ReceiverStream::new(rx)
}

async fn send(
    tx: &mpsc::Sender<Result<WatchResponse, Status>>,
    message: Message,
) -> Result<(), ()> {
    tx.send(Ok(WatchResponse { message: Some(message) })).await.map_err(|_| ())
}
