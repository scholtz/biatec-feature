use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use axum::Router;
use biatec_control_plane::auth::{Providers, github::Github, ldap::Ldap, oidc::Oidc};
use biatec_control_plane::db::{self, Database};
use biatec_control_plane::{
    App,
    alerts::Watcher,
    api,
    billing::{Enforcer, Issuer},
    config::{Config, ProviderConfig, signer_from_env},
    git_source::{self, Syncer},
    grpc::SyncApi,
    guard,
    hub::Hub,
    internal, logging, mail,
    schedule::Scheduler,
    setup,
    warehouse::{self, Exporter},
    webhooks::{Http, Post},
};
use biatec_proto::MAX_MESSAGE_BYTES;
use biatec_proto::clock::SystemClock;
use biatec_proto::sync::sync_service_server::SyncServiceServer;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tonic::codec::CompressionEncoding;
use tonic::transport::Server;
use tracing::{error, info, warn};

#[tokio::main]
async fn main() -> Result<()> {
    let quiet: Vec<_> = db::TALKATIVE.into_iter().chain(api::TALKATIVE).collect();
    tracing_subscriber::fmt()
        .json()
        .with_env_filter(logging::filter(&std::env::var("RUST_LOG").unwrap_or_default(), &quiet))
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
    db.migrate().await.context("database migration")?;
    setup::prepare(&*db, &config).await?;

    if let Some(signer) = &config.signer {
        info!(key = signer.public_key().id(), "snapshots are signed");
    }
    let hub = Arc::new(Hub::new(db.clone(), config.signer));
    hub.refresh().await?;
    let mut background = tokio::task::JoinSet::new();
    background.spawn(hub.clone().run());
    background.spawn(setup::housekeeping(db.clone()));
    background.spawn(Arc::new(Scheduler { db: db.clone() }).run());
    background.spawn(guard::run(db.clone()));
    let clock = Arc::new(SystemClock);
    match Http::new(config.webhook_targets) {
        Ok(sender) => {
            let (sender, clock) = (Arc::new(sender), clock.clone());
            background.spawn(Arc::new(Post { db: db.clone(), sender, clock }).run());
        }
        // Everything else works without them.
        Err(error) => error!(%error, "no messages are sent to webhooks"),
    }

    let app = App {
        db: db.clone(),
        hub: hub.clone(),
        auth: Arc::new(config.auth),
        providers: providers(config.providers),
        self_environment: config.self_environment.into(),
        turns: Default::default(),
        clock,
        webhook_targets: config.webhook_targets,
        warehouses: Arc::new(warehouse::Http {
            google: Default::default(),
            targets: config.webhook_targets,
        }),
        files: Arc::new(git_source::Http { targets: config.webhook_targets }),
        mailer: Arc::new(mail::Watched::new(mail::build(config.mail).context("MAIL_PROVIDER")?)),
        billing: config.billing.map(Arc::new),
    };
    let enforcer =
        Enforcer { db: db.clone(), settings: app.billing.clone(), clock: app.clock.clone() };
    background.spawn(Arc::new(enforcer).run());
    if let Some(settings) = app.billing.clone() {
        let issuer = Issuer { db: db.clone(), settings, clock: app.clock.clone() };
        background.spawn(Arc::new(issuer).run());
    }
    let watcher = Watcher {
        db: db.clone(),
        settings: app.billing.clone(),
        auth: app.auth.clone(),
        mailer: app.mailer.clone(),
        clock: app.clock.clone(),
        mail: config.alerts.clone(),
        offline: Default::default(),
    };
    background.spawn(Arc::new(watcher).run());
    let exporter =
        Exporter { db: db.clone(), connect: app.warehouses.clone(), clock: app.clock.clone() };
    background.spawn(Arc::new(exporter).run());
    let syncer = Syncer { db: db.clone(), clock: app.clock.clone(), files: app.files.clone() };
    background.spawn(Arc::new(syncer).run());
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
    let sync = SyncServiceServer::new(SyncApi { telemetry: db.clone(), hub })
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

fn providers(config: ProviderConfig) -> Providers {
    Providers {
        directory: config.ldap.map(|config| Arc::new(Ldap::new(config)) as _),
        oidc: config.oidc.map(|config| Arc::new(Oidc::new(config)) as _),
        github: config.github.map(|config| Arc::new(Github::new(config)) as _),
    }
}

const CONNECTIONS: u32 = 20;

/// The database often starts at the same time as this service.
async fn connect(url: &str) -> Result<Arc<dyn Database>> {
    for attempt in 1.. {
        match db::connect(url, CONNECTIONS).await {
            Ok(db) => return Ok(db),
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
