//! Writes and deletes the copy one after the other, so that an older snapshot does not replace a
//! newer one. What arrives while a write is under way replaces what was waiting: there is never
//! more than one operation under way and one waiting, however slow the store is.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::runtime::Handle;
use tokio::sync::watch;

use crate::copy::CopyStore;
use crate::source::Snapshot;

#[derive(Default)]
struct Pending {
    clear: bool,
    next: Option<Snapshot>,
    scheduled: bool,
}

pub(crate) struct CopyWriter {
    pub store: Arc<dyn CopyStore>,
    handle: Handle,
    pending: Mutex<Pending>,
    /// Whether nothing is under way or waiting.
    idle: watch::Sender<bool>,
    /// The writer of the run before, whose work comes first.
    before: Mutex<Option<Arc<CopyWriter>>>,
    failed: Box<dyn Fn(&str) + Send + Sync>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl CopyWriter {
    pub fn new(
        store: Arc<dyn CopyStore>,
        handle: Handle,
        before: Option<Arc<Self>>,
        failed: impl Fn(&str) + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            handle,
            pending: Mutex::default(),
            idle: watch::Sender::new(true),
            before: Mutex::new(before),
            failed: Box::new(failed),
        })
    }

    pub fn write(self: &Arc<Self>, snapshot: Snapshot) {
        let mut pending = lock(&self.pending);
        pending.next = Some(snapshot);
        self.schedule(&mut pending);
    }

    /// Deletes the copy, after a write that is under way, so that it does not bring it back.
    pub fn clear(self: &Arc<Self>) {
        let mut pending = lock(&self.pending);
        pending.clear = true;
        pending.next = None;
        self.schedule(&mut pending);
    }

    /// Waits until everything asked for so far is done, also by the writers before.
    pub async fn idle(&self) {
        self.after_the_one_before().await;
        let _ = self.idle.subscribe().wait_for(|idle| *idle).await;
    }

    async fn after_the_one_before(&self) {
        let before = lock(&self.before).clone();
        if let Some(before) = before {
            Box::pin(before.idle()).await;
            // Done with it, so that the writers of many runs do not add up.
            *lock(&self.before) = None;
        }
    }

    fn schedule(self: &Arc<Self>, pending: &mut Pending) {
        if pending.scheduled {
            return;
        }
        pending.scheduled = true;
        self.idle.send_replace(false);
        let writer = self.clone();
        self.handle.spawn(async move { writer.run().await });
    }

    async fn run(&self) {
        self.after_the_one_before().await;
        loop {
            let (clear, next) = {
                let mut pending = lock(&self.pending);
                if !pending.clear && pending.next.is_none() {
                    pending.scheduled = false;
                    self.idle.send_replace(true);
                    return;
                }
                (std::mem::take(&mut pending.clear), pending.next.take())
            };
            if clear {
                self.store.clear().await;
            }
            if let Some(snapshot) = next
                && let Err(error) = self.store.write(&snapshot).await
            {
                (self.failed)(&error);
            }
        }
    }
}
