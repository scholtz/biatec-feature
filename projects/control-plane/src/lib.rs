//! Management of flags, and distribution of snapshots to edges.

pub mod alerts;
pub mod api;
pub mod auth;
pub mod billing;
pub mod change;
pub mod compile;
pub mod config;
pub mod db;
pub mod error;
pub mod events;
pub mod git_source;
pub mod grpc;
pub mod guard;
pub mod hub;
pub mod internal;
pub mod limits;
pub mod logging;
pub mod mail;
pub mod messages;
pub mod model;
pub mod schedule;
pub mod scim;
pub mod setup;
pub mod stats;
pub mod warehouse;
pub mod webhooks;

use std::sync::Arc;

use biatec_proto::clock::Clock;

/// State shared by all requests.
#[derive(Clone)]
pub struct App {
    pub db: Arc<dyn db::Database>,
    pub hub: Arc<hub::Hub>,
    pub auth: Arc<config::AuthConfig>,
    pub providers: auth::Providers,
    pub self_environment: Arc<str>,
    pub turns: Arc<limits::Turns>,
    pub clock: Arc<dyn Clock>,
    pub webhook_targets: webhooks::Targets,
    pub mailer: Arc<dyn mail::Mailer>,
    pub warehouses: Arc<dyn warehouse::Connect>,
    /// Reads the flag files that environments follow.
    pub files: Arc<dyn git_source::Files>,
    /// `None` when the service is free, as on a self-hosted installation.
    pub billing: Option<Arc<billing::Settings>>,
}

/// `ring` builds without extra tools on all platforms. Its lack of
/// post-quantum key exchange is the reason for the deprecation upstream.
#[allow(deprecated)]
pub fn tls_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}
