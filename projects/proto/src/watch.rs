//! Server side of `SyncService.Watch`, shared by the control plane and edges.

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, watch};
use tokio_stream::wrappers::ReceiverStream;
use tonic::Status;

use crate::sha256;
use crate::sync::watch_response::Message;
use crate::sync::{Heartbeat, Snapshot, SyncComplete, WatchRequest, WatchResponse};

/// For `WatchRequest.held_signatures`.
pub fn signature_hash(snapshot: &Snapshot) -> Vec<u8> {
    if snapshot.signature.is_empty() { vec![] } else { sha256(&snapshot.signature) }
}

pub const HEARTBEAT: Duration = Duration::from_secs(15);

/// The state that the sender has.
pub struct Current {
    pub snapshots: Vec<Arc<Snapshot>>,
    /// Names of all existing projects, unless the sender does not know them.
    pub projects: Option<BTreeSet<String>>,
    /// Whether the sender has the newest state of all projects.
    pub complete: bool,
}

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
        let mut signatures: HashMap<String, Vec<u8>> = request.held_signatures;
        let mut announced: Option<(BTreeSet<String>, bool)> = None;
        loop {
            changes.borrow_and_update();
            let Current { snapshots, projects, complete } = match current().await {
                Ok(current) => current,
                Err(status) => {
                    let _ = tx.send(Err(status)).await;
                    return;
                }
            };
            let present: BTreeSet<String> = snapshots.iter().map(|s| s.project.clone()).collect();
            for snapshot in snapshots {
                if snapshot.schema_version > request.max_schema_version
                    || (held.get(&snapshot.project) == Some(&snapshot.checksum)
                        // Older clients do not say which revision they hold.
                        && revisions.get(&snapshot.project).is_none_or(|r| *r == snapshot.revision)
                        && signatures
                            .get(&snapshot.project)
                            .is_none_or(|h| snapshot.signature.is_empty() || *h == signature_hash(&snapshot)))
                {
                    continue;
                }
                revisions.insert(snapshot.project.clone(), snapshot.revision);
                held.insert(snapshot.project.clone(), snapshot.checksum.clone());
                signatures.insert(snapshot.project.clone(), signature_hash(&snapshot));
                if send(&tx, Message::Snapshot(snapshot.as_ref().clone())).await.is_err() {
                    return;
                }
            }
            held.retain(|project, _| present.contains(project));
            revisions.retain(|project, _| present.contains(project));
            signatures.retain(|project, _| present.contains(project));
            // Without a list, nobody can say that the state is complete.
            let complete = complete && projects.is_some();
            // Older clients take an empty list for a broken server.
            let understood = projects.is_some() || request.accepts_incomplete;
            let state = (projects.unwrap_or_default(), complete);
            if understood && announced.as_ref() != Some(&state) {
                let names = state.0.iter().cloned().collect();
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
