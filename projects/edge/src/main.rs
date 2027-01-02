//! Data plane of Biatec Feature.
//!
//! Runs inside an environment, keeps a copy of all flags of that environment
//! and evaluates them without the control plane.

mod cache;
mod config;
mod deferred;
mod events;
mod flagd;
mod grpc;
mod http;
mod limit;
mod redis_cache;
mod relay;
mod restore;
mod source;
mod store;
mod upstream;

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use biatec_proto::clock::{Clock, SystemClock};
use biatec_proto::flagd::evaluation_v1::service_server::ServiceServer as EvaluationV1;
use biatec_proto::flagd::evaluation_v2::service_server::ServiceServer as EvaluationV2;
use biatec_proto::flagd::sync::flag_sync_service_server::FlagSyncServiceServer;
use biatec_proto::sync::sync_service_server::SyncServiceServer;
use biatec_proto::{MAX_MESSAGE_BYTES, sha256};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tonic::codec::CompressionEncoding;
use tonic::transport::Server;
use tracing::{info, warn};

use cache::{Cache, Files};
use config::Config;
use deferred::Deferred;
use grpc::{Grpc, Replicas};
use redis_cache::Redis;
use source::Source;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .json()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let config = Config::from_env()?;
    info!(signatures = !config.trusted_keys.is_empty(), "starting");
    let store = Arc::new(store::Store::new(
        cache(&config)?,
        store::Trust { keys: config.trusted_keys.clone(), environment: config.environment.clone() },
    ));
    // Before anything that takes time, so that a signal is not lost.
    let stop = shutdown_signal();
    let restoring = restore::start(store.clone()).await;
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let events = Arc::new(events::Events::new(clock.clone()));
    let source: Arc<dyn Source> =
        Arc::new(Grpc::new(&config.upstream_url, config.upstream_ca.as_deref(), &config.edge_key)?);
    let upstream = Arc::new(upstream::Upstream::new(
        source.clone(),
        config.instance_id.clone(),
        store.clone(),
        events.clone(),
    ));

    let mut background = tokio::task::JoinSet::new();
    background.spawn(restore::retry(store.clone(), restoring));
    background.spawn(upstream.clone().follow());
    background.spawn(upstream.clone().report());
    if let Some(peers) = config.peers.clone() {
        let replicas = Replicas::new(peers, config.edge_key.clone());
        background.spawn(upstream.clone().bootstrap_from(Arc::new(replicas)));
    }

    let context_values = Arc::new(config.context_values.clone());
    let app = http::App {
        store: store.clone(),
        events: events.clone(),
        limit: Arc::new(limit::RateLimit::new(config.rate_limit)),
        refetches: Arc::new(http::refetches(config.rate_limit)),
        streams: limit::Streams::new(config.streams),
        context_values: context_values.clone(),
        clock: clock.clone(),
    };
    let serve = |name: &'static str, addr, router: axum::Router, stop: watch::Receiver<bool>| async move {
        let listener = TcpListener::bind(addr).await.with_context(|| format!("{name} {addr}"))?;
        info!(%addr, "{name} listening");
        axum::serve(listener, router).with_graceful_shutdown(stopped(stop)).await?;
        anyhow::Ok(())
    };
    let public = serve(
        "ofrep",
        config.http_addr,
        http::router(app.clone(), &config.cors_origins),
        stop.clone(),
    );
    let internal = serve(
        "internal",
        config.internal_addr,
        http::internal(app, upstream.clone()),
        stop.clone(),
    );

    let relay =
        relay::Relay { store: store.clone(), upstream: source, key_hash: sha256(&config.edge_key) };
    let sync = Server::builder()
        .http2_keepalive_interval(Some(Duration::from_secs(20)))
        .add_service(
            SyncServiceServer::new(relay)
                .send_compressed(CompressionEncoding::Gzip)
                .max_decoding_message_size(MAX_MESSAGE_BYTES),
        )
        .serve_with_shutdown(config.sync_addr, stopped(stop.clone()));

    let cached = store.clone();
    let flagd = async {
        let Some(addr) = config.flagd_addr else { return Ok(()) };
        info!(%addr, require_key = config.flagd_require_key, "flagd listening");
        let require_key = config.flagd_require_key;
        let service = flagd::Flagd { store, events, require_key, context_values, clock };
        Server::builder()
            .http2_keepalive_interval(Some(Duration::from_secs(20)))
            .add_service(FlagSyncServiceServer::new(service.clone()))
            .add_service(EvaluationV1::new(service.clone()))
            .add_service(EvaluationV2::new(service))
            .serve_with_shutdown(addr, stopped(stop.clone()))
            .await
            .context("flagd")
    };

    let servers =
        async { tokio::try_join!(public, internal, async { sync.await.context("sync") }, flagd) };
    let mut stopping = stop.clone();
    tokio::select! {
        result = servers => { result?; }
        // Streams stay open for as long as clients like, so do not wait forever.
        () = async { stopped_ref(&mut stopping).await; tokio::time::sleep(Duration::from_secs(8)).await } => {}
    }
    if !matches!(tokio::time::timeout(Duration::from_secs(10), upstream.drain()).await, Ok(true)) {
        warn!("not all events were sent");
    }
    // What is not written now is written by another replica, or not at all.
    let flushed = tokio::task::spawn_blocking(move || cached.flush_cache(Duration::from_secs(3)));
    if !flushed.await.unwrap_or(false) {
        warn!("the latest flags were not written to the cache");
    }
    info!("stopped");
    Ok(())
}

/// Redis if it is set up, otherwise the files in `DATA_DIR`.
fn cache(config: &Config) -> Result<Option<Box<dyn Cache>>> {
    if let Some(url) = &config.redis_url {
        let redis =
            Redis::new(url, config.redis_ca.as_deref(), &config.redis_prefix, &config.edge_key)?;
        info!(address = redis.address(), "snapshots are kept in Redis");
        return Ok(Some(Box::new(Deferred::new(Arc::new(redis)))));
    }
    Ok(config.data_dir.clone().map(|dir| Box::new(Files::new(dir)) as _))
}

async fn stopped(mut stop: watch::Receiver<bool>) {
    stopped_ref(&mut stop).await;
}

async fn stopped_ref(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|stop| *stop).await;
}

fn shutdown_signal() -> watch::Receiver<bool> {
    let (tx, rx) = watch::channel(false);
    // The handlers are in place when this returns, not when the task runs first.
    #[cfg(unix)]
    let signals = {
        use tokio::signal::unix::{SignalKind, signal};
        (signal(SignalKind::terminate()), signal(SignalKind::interrupt()))
    };
    tokio::spawn(async move {
        #[cfg(unix)]
        if let (Ok(mut terminate), Ok(mut interrupt)) = signals {
            tokio::select! {
                _ = terminate.recv() => {}
                _ = interrupt.recv() => {}
            }
        }
        #[cfg(not(unix))]
        let _ = tokio::signal::ctrl_c().await;
        info!("shutting down");
        let _ = tx.send(true);
    });
    rx
}
