//! The [OpenFeature](https://openfeature.dev) provider of Biatec Feature for Rust servers.
//!
//! It reads the flags from the edge of Biatec Feature (the flagd sync stream, usually port 8013),
//! evaluates them in the application with [`biatec_engine`], the engine of the edge, and keeps
//! working when the edge cannot be reached. See the README for what it adds to the
//! `open-feature` SDK, which has no events, tracking or shutdown of providers.
//!
//! ```no_run
//! # async fn example() -> Result<(), Box<dyn std::error::Error>> {
//! use biatec_feature_provider::{BiatecFeatureProvider, Options};
//! use open_feature::{EvaluationContext, OpenFeature};
//!
//! let provider = BiatecFeatureProvider::new(Options::new("edge.example.com:8013", "server-key"))?;
//! provider.start().await?;
//! OpenFeature::singleton_mut().await.set_provider(provider.clone()).await;
//!
//! let client = OpenFeature::singleton().await.create_client();
//! let context = EvaluationContext::default().with_targeting_key("user-1");
//! let on = client.get_bool_value("new-checkout", Some(&context), None).await.unwrap_or(false);
//! # let _ = on;
//! provider.shutdown().await;
//! # Ok(())
//! # }
//! ```

mod cache;
mod context;
mod copy;
mod emitter;
mod events;
mod flags;
mod helpers;
mod options;
mod provider;
#[cfg(feature = "redis")]
mod redis_copy;
mod source;
mod writer;

pub use copy::{CopyStore, DirectoryCopy, Saved, copy_source};
pub use emitter::{ErrorCode, EventKind, HandlerId, ProviderEvent};
pub use events::{Collector, Exposure, HttpCollector, TrackingDetails};
pub use helpers::{Detailed, TelemetryEvent, TelemetryHook, detailed, shutdown};
pub use options::{ConfigError, CopyLocation, CopyOptions, Options, Tls};
pub use provider::{BiatecFeatureProvider, Clock, InitError, Parts, ProviderState, SystemClock};
#[cfg(feature = "redis")]
pub use redis_copy::{RedisCommands, RedisConnection, RedisCopy, RedisOptions};
pub use source::{Failure, FlagSource, GrpcSource, Snapshot, SourceListener, Watch};
