//! The events of the provider (specification 5), which the Rust SDK does not have.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    /// `PROVIDER_READY`
    Ready,
    /// `PROVIDER_STALE`
    Stale,
    /// `PROVIDER_ERROR`
    Error,
    /// `PROVIDER_CONFIGURATION_CHANGED`
    ConfigurationChanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    /// `GENERAL`
    General,
    /// `PROVIDER_FATAL`
    ProviderFatal,
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::General => "GENERAL",
            Self::ProviderFatal => "PROVIDER_FATAL",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderEvent {
    pub kind: EventKind,
    pub message: Option<String>,
    /// Of error events.
    pub error_code: Option<ErrorCode>,
    /// Of configuration changes: the keys of the flags that changed.
    pub flags_changed: Vec<String>,
}

impl ProviderEvent {
    pub(crate) fn new(kind: EventKind, message: impl Into<Option<String>>) -> Self {
        Self { kind, message: message.into(), error_code: None, flags_changed: Vec::new() }
    }

    pub(crate) fn error(code: ErrorCode, message: &str) -> Self {
        Self { error_code: Some(code), ..Self::new(EventKind::Error, message.to_owned()) }
    }
}

/// Identifies a handler, to remove it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HandlerId(u64);

type Handler = Arc<dyn Fn(&ProviderEvent) + Send + Sync>;

#[derive(Default)]
struct Handlers {
    next: u64,
    list: Vec<(HandlerId, EventKind, Handler)>,
}

#[derive(Default)]
pub(crate) struct Emitter(Mutex<Handlers>);

impl Emitter {
    fn lock(&self) -> MutexGuard<'_, Handlers> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn add(&self, kind: EventKind, handler: Handler) -> HandlerId {
        let mut handlers = self.lock();
        handlers.next += 1;
        let id = HandlerId(handlers.next);
        handlers.list.push((id, kind, handler));
        id
    }

    pub fn remove(&self, id: HandlerId) {
        self.lock().list.retain(|(other, ..)| *other != id);
    }

    pub fn emit(&self, event: &ProviderEvent) {
        let handlers: Vec<Handler> = self
            .lock()
            .list
            .iter()
            .filter(|(_, kind, _)| *kind == event.kind)
            .map(|(.., handler)| handler.clone())
            .collect();
        for handler in handlers {
            call(&handler, event);
        }
    }
}

/// A handler that panics does not keep the others from running (specification 5.2.5).
pub(crate) fn call(handler: &Handler, event: &ProviderEvent) {
    if catch_unwind(AssertUnwindSafe(|| handler(event))).is_err() {
        log::error!("Biatec Feature: a handler of the event {:?} panicked", event.kind);
    }
}
