use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use axum::Router;
use biatec_control_plane::{
    App, api,
    config::{Config, signer_from_env},
    grpc::SyncApi,
    hub::Hub,
    internal, setup,
};
use biatec_proto::MAX_MESSAGE_BYTES;
use biatec_proto::sync::sync_service_server::SyncServiceServer;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tonic::codec::CompressionEncoding;
use tonic::transport::Server;
use tracing::{info, warn};

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .json()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    biatec_control_plane::tls_provider()
        .install_default()
        .map_err(|_| anyhow::anyhow!("a TLS provider is already installed"))?;
    // Prints the API description, for documentation and client generators.
    if std::env::args().nth(1).as_deref() == Some("openapi") {
        println!("{}", serde_json::to_string_pretty(&api::document())?);
        return Ok(());
    }
    // Prints the key that edges and applications need to check the signatures.
    if std::env::args().nth(1).as_deref() == Some("public-key") {
        let signer = signer_from_env()?.context("SIGNING_KEY is required")?;
        println!("{}", signer.public_key());
        return Ok(());
    }
    let config = Config::from_env()?;
    let db = connect(&config.database_url).await?;
    // Migrations only add things, so that the previous version still works with
    // the schema of this one and a rollback is possible.
    let mut migrations = sqlx::migrate!();
    migrations.set_ignore_missing(true).run(&db).await.context("database migration")?;
    setup::prepare(&db, &config).await?;

    if let Some(signer) = &config.signer {
        info!(key = signer.public_key().id(), "snapshots are signed");
    }
    let hub = Arc::new(Hub::new(config.signer));
    hub.refresh(&db).await?;
    let mut background = tokio::task::JoinSet::new();
    background.spawn(hub.clone().run(db.clone()));
    background.spawn(setup::housekeeping(db.clone()));

    let app = App {
        db: db.clone(),
        hub: hub.clone(),
        auth: Arc::new(config.auth),
        self_environment: config.self_environment.into(),
        turns: Default::default(),
    };
    let stop = shutdown_signal();
    let serve = |name: &'static str, addr, router: Router| {
        let stop = stop.clone();
        async move {
            let listener =
                TcpListener::bind(addr).await.with_context(|| format!("{name} {addr}"))?;
            info!(%addr, "{name} listening");
            axum::serve(listener, router).with_graceful_shutdown(stopped(stop)).await?;
            anyhow::Ok(())
        }
    };
    let sync = SyncServiceServer::new(SyncApi { db: app.db.clone(), hub })
        .send_compressed(CompressionEncoding::Gzip)
        .max_decoding_message_size(MAX_MESSAGE_BYTES);
    let grpc = async {
        info!(addr = %config.grpc_addr, "sync listening");
        Server::builder()
            .http2_keepalive_interval(Some(Duration::from_secs(20)))
            .add_service(sync)
            .serve_with_shutdown(config.grpc_addr, stopped(stop.clone()))
            .await
            .context("sync")
    };
    let api = serve("api", config.http_addr, api::router(app));
    let internal = serve("internal", config.internal_addr, internal::router(db));
    tokio::select! {
        result = async { tokio::try_join!(api, internal, grpc) } => { result?; }
        // Edge streams never end by themselves. Edges reconnect elsewhere.
        () = async { stopped(stop.clone()).await; tokio::time::sleep(Duration::from_secs(8)).await } => {}
    }
    info!("stopped");
    Ok(())
}

/// The database often starts at the same time as this service.
async fn connect(url: &str) -> Result<PgPool> {
    let options = PgPoolOptions::new().max_connections(20).acquire_timeout(Duration::from_secs(5));
    for attempt in 1.. {
        match options.clone().connect(url).await {
            Ok(pool) => return Ok(pool),
            Err(error) if attempt < 30 => {
                warn!(%error, "waiting for the database");
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            Err(error) => return Err(error).context("database"),
        }
    }
    unreachable!()
}

async fn stopped(mut stop: watch::Receiver<bool>) {
    let _ = stop.wait_for(|stop| *stop).await;
}

fn shutdown_signal() -> watch::Receiver<bool> {
    let (tx, rx) = watch::channel(false);
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            if let Ok(mut terminate) = signal(SignalKind::terminate()) {
                tokio::select! {
                    _ = terminate.recv() => {}
                    _ = tokio::signal::ctrl_c() => {}
                }
            }
        }
        #[cfg(not(unix))]
        let _ = tokio::signal::ctrl_c().await;
        info!("shutting down");
        let _ = tx.send(true);
    });
    rx
}
