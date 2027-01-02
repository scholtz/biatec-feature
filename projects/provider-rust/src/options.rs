use std::path::PathBuf;
use std::time::Duration;

/// How the connection to the edge is encrypted.
#[derive(Debug, Clone)]
pub enum Tls {
    /// The certificates of the system.
    System,
    /// These root certificates, in PEM.
    Roots(Vec<u8>),
}

/// Where the saved copy of the flags is kept.
#[derive(Clone)]
pub enum CopyLocation {
    /// A file in this directory.
    Directory(PathBuf),
    /// A key in Redis, for containers without a disk that outlives them.
    #[cfg(feature = "redis")]
    Redis(crate::RedisOptions),
}

/// The saved copy of the flags, used only when the edge cannot be reached at the start.
#[derive(Clone)]
pub struct CopyOptions {
    pub location: CopyLocation,
    /// Older copies are not used. Without it a copy never expires.
    pub max_age: Option<Duration>,
    /// How often the copy is written again while the edge can be reached. Default: the smaller
    /// of 5 minutes and `max_age / 4`, at least 1 s.
    pub refresh: Option<Duration>,
}

impl CopyOptions {
    pub fn directory(path: impl Into<PathBuf>) -> Self {
        Self { location: CopyLocation::Directory(path.into()), max_age: None, refresh: None }
    }

    #[cfg(feature = "redis")]
    pub fn redis(options: crate::RedisOptions) -> Self {
        Self { location: CopyLocation::Redis(options), max_age: None, refresh: None }
    }
}

/// The options of the provider. [`Options::new`] gives the defaults.
///
/// It has no `Debug`, because it holds the key.
#[derive(Clone)]
pub struct Options {
    /// `host:port` of the flagd sync port of the edge, usually 8013.
    pub address: String,
    /// Server SDK key. White space around it is ignored.
    pub key: String,
    /// Name of the project, sent as a selector. Not needed when the key belongs to one.
    pub project: Option<String>,
    /// Off by default.
    pub tls: Option<Tls>,
    /// Base address of the HTTP port of the edge, usually `http://…:8080`, for exposure and
    /// tracking. Without it nothing is sent.
    pub url: Option<String>,
    /// Between deliveries of events. Default 5 s.
    pub flush_interval: Duration,
    /// Longest wait for the last events on shutdown. Default 5 s.
    pub close_timeout: Duration,
    /// How long a start waits for the edge before it turns to the saved copy, or fails.
    /// Default 2 s.
    pub connect_timeout: Duration,
    /// First pause between connection attempts. Default 500 ms.
    pub backoff: Duration,
    /// Longest pause between connection attempts. Default 30 s.
    pub max_backoff: Duration,
    /// Off by default.
    pub copy: Option<CopyOptions>,
    /// Keeps at most this many results in memory (the evaluation cache). Off by default;
    /// [`Options::DEFAULT_CACHE_SIZE`] is a usual size.
    pub cache: Option<usize>,
    /// Declares the provider bound to this domain, which becomes part of the identity of the
    /// saved copy. The SDK does not tell a provider its domain, so it is given here.
    pub domain: Option<String>,
}

impl Options {
    pub const DEFAULT_CACHE_SIZE: usize = 1000;

    pub fn new(address: impl Into<String>, key: impl Into<String>) -> Self {
        Self {
            address: address.into(),
            key: key.into(),
            project: None,
            tls: None,
            url: None,
            flush_interval: Duration::from_secs(5),
            close_timeout: Duration::from_secs(5),
            connect_timeout: Duration::from_secs(2),
            backoff: Duration::from_millis(500),
            max_backoff: Duration::from_secs(30),
            copy: None,
            cache: None,
            domain: None,
        }
    }
}

/// Options from which no provider can be made.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("{0}")]
pub struct ConfigError(pub String);

/// Removes what ECMAScript `String.prototype.trim` removes, as every Biatec provider does, so
/// that all of them name the saved copy alike.
pub(crate) fn trim(text: &str) -> &str {
    text.trim_matches(|c| {
        matches!(
            c,
            '\u{9}'..='\u{d}'
                | ' '
                | '\u{a0}'
                | '\u{1680}'
                | '\u{2000}'..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
        )
    })
}
