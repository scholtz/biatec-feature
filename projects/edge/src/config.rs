use std::net::SocketAddr;
use std::path::PathBuf;
use std::str::FromStr;

use anyhow::{Context, Result, ensure};
use biatec_signing::TrustedKeys;
use serde_json::{Map, Value};

/// Settings, read from environment variables.
pub struct Config {
    /// `UPSTREAM_URL`: control plane or parent edge, `http://` or `https://`.
    pub upstream_url: String,
    /// `UPSTREAM_CA_FILE`: additional trusted CA in PEM format.
    pub upstream_ca: Option<String>,
    /// `EDGE_KEY`: secret that selects the environment.
    pub edge_key: String,
    /// `TRUSTED_KEYS`: public keys of the control plane, separated by commas. The edge
    /// then only uses flags that are signed with one of them.
    pub trusted_keys: TrustedKeys,
    /// `EDGE_ENVIRONMENT`: the edge refuses flags of any other one. Required with
    /// `TRUSTED_KEYS`, because the control plane signs all environments with one key.
    pub environment: Option<String>,
    /// `INSTANCE_ID`: defaults to the host name, which is the pod name.
    pub instance_id: String,
    /// `DATA_DIR`: directory for the last known good snapshots.
    pub data_dir: Option<PathBuf>,
    /// `REDIS_URL`: keeps the snapshots in Redis or Valkey instead. `redis://` or
    /// `rediss://`, with the password. Never log it.
    pub redis_url: Option<String>,
    /// `REDIS_CA_FILE`: certificate authority of the Redis server in PEM format.
    pub redis_ca: Option<String>,
    /// `REDIS_PREFIX`: start of the names in Redis.
    pub redis_prefix: String,
    /// `PEERS`: `host:port` that resolves to all replicas.
    pub peers: Option<String>,
    /// `HTTP_ADDR`: OFREP and events.
    pub http_addr: SocketAddr,
    /// `INTERNAL_ADDR`: probes and metrics.
    pub internal_addr: SocketAddr,
    /// `SYNC_ADDR`: gRPC for peers and child edges.
    pub sync_addr: SocketAddr,
    /// `FLAGD_ADDR`: flagd gRPC. Disabled when empty.
    pub flagd_addr: Option<SocketAddr>,
    /// `FLAGD_REQUIRE_KEY`: require a server SDK key on the flagd listener.
    pub flagd_require_key: bool,
    /// `CORS_ORIGINS`: comma separated list, `*` allows every origin.
    pub cors_origins: Vec<String>,
    /// `RATE_LIMIT_PER_SECOND`: OFREP and event requests per SDK key, counted
    /// in each replica. 0 means no limit.
    pub rate_limit: u32,
    /// `STREAMS_PER_PROJECT`: open event streams, counted in each replica. 0 means
    /// no limit.
    pub streams: usize,
    /// `CONTEXT_VALUES`: JSON object that is added to the context of every
    /// evaluation, such as the region. It wins over values of the application.
    pub context_values: Map<String, Value>,
}

/// Where the settings come from: the environment of the process, or what a test gives.
struct Vars<'a>(&'a dyn Fn(&str) -> Option<String>);

fn process(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

impl Vars<'_> {
    fn var(&self, name: &str) -> Option<String> {
        (self.0)(name).map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
    }

    /// The content of the file that the variable names.
    fn file(&self, name: &str) -> Result<Option<String>> {
        let read =
            |path: String| std::fs::read_to_string(&path).with_context(|| format!("{name} {path}"));
        self.var(name).map(read).transpose()
    }

    fn parsed<T: FromStr>(&self, name: &str, default: &str) -> Result<T>
    where
        T::Err: std::error::Error + Send + Sync + 'static,
    {
        self.var(name)
            .as_deref()
            .unwrap_or(default)
            .parse()
            .with_context(|| format!("{name} is invalid"))
    }
}

impl Config {
    pub fn from_env() -> Result<Self> {
        Self::read(&Vars(&process))
    }

    fn read(env: &Vars) -> Result<Self> {
        let (trusted_keys, environment) =
            trust(env.parsed("TRUSTED_KEYS", "")?, env.var("EDGE_ENVIRONMENT"))?;
        Ok(Self {
            upstream_url: env.var("UPSTREAM_URL").context("UPSTREAM_URL is required")?,
            upstream_ca: env.file("UPSTREAM_CA_FILE")?,
            edge_key: env.var("EDGE_KEY").context("EDGE_KEY is required")?,
            trusted_keys,
            environment,
            instance_id: env
                .var("INSTANCE_ID")
                .or_else(|| env.var("HOSTNAME"))
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            data_dir: env.var("DATA_DIR").map(PathBuf::from),
            redis_url: env.var("REDIS_URL"),
            redis_ca: env.file("REDIS_CA_FILE")?,
            redis_prefix: env.var("REDIS_PREFIX").unwrap_or_else(|| "biatec-feature".into()),
            peers: env.var("PEERS"),
            http_addr: env.parsed("HTTP_ADDR", "0.0.0.0:8080")?,
            internal_addr: env.parsed("INTERNAL_ADDR", "0.0.0.0:9100")?,
            sync_addr: env.parsed("SYNC_ADDR", "0.0.0.0:9090")?,
            flagd_addr: env
                .var("FLAGD_ADDR")
                .map(|a| a.parse().context("FLAGD_ADDR is invalid"))
                .transpose()?,
            flagd_require_key: env.parsed("FLAGD_REQUIRE_KEY", "false")?,
            cors_origins: env
                .var("CORS_ORIGINS")
                .unwrap_or_else(|| "*".into())
                .split(',')
                .map(|o| o.trim().to_owned())
                .collect(),
            rate_limit: env.parsed("RATE_LIMIT_PER_SECOND", "0")?,
            streams: env.parsed("STREAMS_PER_PROJECT", "0")?,
            context_values: context_values(env.var("CONTEXT_VALUES").as_deref().unwrap_or("{}"))?,
        })
    }
}

fn trust(keys: TrustedKeys, environment: Option<String>) -> Result<(TrustedKeys, Option<String>)> {
    ensure!(
        keys.is_empty() || environment.is_some(),
        "TRUSTED_KEYS needs EDGE_ENVIRONMENT, the key of the environment"
    );
    Ok((keys, environment))
}

fn context_values(text: &str) -> Result<Map<String, Value>> {
    let values: Map<String, Value> =
        serde_json::from_str(text).context("CONTEXT_VALUES must be a JSON object")?;
    // All users would be the same one.
    ensure!(!values.contains_key("targetingKey"), "CONTEXT_VALUES must not have a targetingKey");
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trusted_keys_need_an_environment() {
        let signer: biatec_signing::Signer =
            "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=".parse().unwrap();
        let keys: TrustedKeys = signer.public_key().to_string().parse().unwrap();
        assert!(trust(keys.clone(), None).is_err());
        assert!(trust(keys, Some("production".into())).is_ok());
        assert!(trust(TrustedKeys::default(), None).is_ok());
    }

    #[test]
    fn context_values_are_an_object_without_a_targeting_key() {
        assert_eq!(context_values(r#"{"region":"eu"}"#).unwrap()["region"], "eu");
        for text in ["null", "[1]", r#"{"targetingKey":"u"}"#] {
            assert!(context_values(text).is_err(), "{text}");
        }
    }

    fn read(variables: &[(&str, &str)]) -> Result<Config, String> {
        let lookup = |name: &str| {
            variables.iter().rev().find(|(n, _)| *n == name).map(|(_, v)| (*v).to_owned())
        };
        Config::read(&Vars(&lookup)).map_err(|error| format!("{error:#}"))
    }

    const NEEDED: [(&str, &str); 2] = [("UPSTREAM_URL", "http://control"), ("EDGE_KEY", "k")];

    #[test]
    fn an_edge_needs_an_upstream_and_a_key() {
        assert!(read(&NEEDED[1..]).err().unwrap().contains("UPSTREAM_URL"));
        assert!(read(&NEEDED[..1]).err().unwrap().contains("EDGE_KEY"));
        let config = read(&NEEDED).unwrap();
        assert_eq!((config.http_addr.port(), config.sync_addr.port()), (8080, 9090));
        assert_eq!((config.rate_limit, config.streams), (0, 0));
        assert_eq!(config.cors_origins, ["*"]);
        assert!(config.flagd_addr.is_none() && !config.flagd_require_key);
        assert!(config.trusted_keys.is_empty() && config.data_dir.is_none());
        assert!(!config.instance_id.is_empty());
        let named = [&NEEDED[..], &[("HOSTNAME", "pod-1")]].concat();
        assert_eq!(read(&named).unwrap().instance_id, "pod-1");
    }

    #[test]
    fn redis_is_off_unless_it_is_set_up() {
        let config = read(&NEEDED).unwrap();
        assert!(config.redis_url.is_none() && config.redis_ca.is_none());
        assert_eq!(config.redis_prefix, "biatec-feature");
        let set = [("REDIS_URL", "redis://cache"), ("REDIS_PREFIX", "eu"), ("DATA_DIR", "d")];
        let config = read(&[&NEEDED[..], &set].concat()).unwrap();
        assert_eq!(config.redis_url.as_deref(), Some("redis://cache"));
        assert_eq!((config.redis_prefix.as_str(), config.data_dir.is_some()), ("eu", true));
    }

    #[test]
    fn values_that_make_no_sense_are_refused() {
        for (name, value) in [
            ("HTTP_ADDR", "x"),
            ("FLAGD_ADDR", "x"),
            ("FLAGD_REQUIRE_KEY", "yes"),
            ("RATE_LIMIT_PER_SECOND", "-1"),
            ("STREAMS_PER_PROJECT", "x"),
            ("CONTEXT_VALUES", "[]"),
            ("TRUSTED_KEYS", "x"),
            ("UPSTREAM_CA_FILE", "no/such/file"),
            ("REDIS_CA_FILE", "no/such/file"),
        ] {
            let error = read(&[&NEEDED[..], &[(name, value)]].concat()).err().unwrap_or_default();
            assert!(error.contains(name), "{name}: {error}");
        }
    }
}
