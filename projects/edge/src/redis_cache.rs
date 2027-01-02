//! Snapshots in Redis or Valkey.
//!
//! One hash for each installation and environment. Each project has a field with
//! its snapshot, and one with the hash of it, so that comparing is cheap. Every
//! call blocks, with a timeout. `deferred.rs` keeps the writes away from the
//! evaluation.

use std::io::{Error, ErrorKind, Result};
use std::sync::Mutex;
use std::time::Duration;

use biatec_proto::sha256;
use redis::{Client, Cmd, Connection, FromRedisValue, TlsCertificates};

use crate::cache::Cache;
use crate::store::lock;

/// Of the field with the hash. No entry has a dot in its name.
const HASH: &str = ".sha256";

/// For connecting, and for each read and write of the connection.
const TIMEOUT: Duration = Duration::from_secs(3);

pub struct Redis {
    client: Client,
    key: String,
    timeout: Duration,
    /// None before the first call and after a failed one.
    connection: Mutex<Option<Connection>>,
}

impl Redis {
    /// Does not connect yet. `ca` is a certificate in PEM format, to be trusted
    /// instead of those of the system.
    pub fn new(url: &str, ca: Option<&str>, prefix: &str, edge_key: &str) -> anyhow::Result<Self> {
        let client = match ca {
            None => Client::open(url),
            Some(ca) => {
                let certificates = TlsCertificates { client_tls: None, root_cert: Some(ca.into()) };
                Client::build_with_tls(url, certificates)
            }
        };
        // The errors of the library are not passed on: the address has the password.
        let client = client.map_err(|_| {
            anyhow::anyhow!(
                "REDIS_URL is not redis://[user:password@]host[:port][/database] or rediss://, \
                 or REDIS_CA_FILE is not usable with it"
            )
        })?;
        Ok(Self {
            client,
            key: key(prefix, edge_key),
            timeout: TIMEOUT,
            connection: Mutex::default(),
        })
    }

    /// Host and port, without the password.
    pub fn address(&self) -> String {
        self.client.get_connection_info().addr().to_string()
    }

    fn call<T: FromRedisValue>(&self, command: &Cmd) -> Result<T> {
        let mut held = lock(&self.connection);
        let mut connection = match held.take() {
            Some(connection) => connection,
            None => {
                let connection = self.client.get_connection_with_timeout(self.timeout);
                let connection = connection.map_err(Error::other)?;
                connection.set_read_timeout(Some(self.timeout)).map_err(Error::other)?;
                connection.set_write_timeout(Some(self.timeout)).map_err(Error::other)?;
                connection
            }
        };
        let answer = command.query(&mut connection).map_err(Error::other)?;
        // Kept only after success: an answer that came too late would be read as
        // the one of the next command.
        *held = Some(connection);
        Ok(answer)
    }
}

/// The edge key selects the environment of one installation, so no other one has
/// the same. This hash is not the one that the control plane knows the key by.
fn key(prefix: &str, edge_key: &str) -> String {
    let hash = sha256(format!("redis cache:{edge_key}"));
    let hex: String = hash[..16].iter().map(|b| format!("{b:02x}")).collect();
    format!("{prefix}:{hex}")
}

impl Cache for Redis {
    fn ids(&self) -> Result<Vec<String>> {
        let mut ids: Vec<String> = self.call(redis::cmd("HKEYS").arg(&self.key))?;
        ids.retain(|id| !id.ends_with(HASH));
        Ok(ids)
    }

    fn read(&self, id: &str) -> Result<Vec<u8>> {
        let value: Option<Vec<u8>> = self.call(redis::cmd("HGET").arg(&self.key).arg(id))?;
        value.ok_or_else(|| ErrorKind::NotFound.into())
    }

    fn write(&self, id: &str, data: &[u8]) -> Result<()> {
        // One command, so that both change together.
        let mut command = redis::cmd("HSET");
        command.arg(&self.key).arg(id).arg(data).arg(format!("{id}{HASH}")).arg(sha256(data));
        self.call(&command)
    }

    fn holds(&self, id: &str, data: &[u8]) -> Result<bool> {
        let field = format!("{id}{HASH}");
        let found: Option<Vec<u8>> = self.call(redis::cmd("HGET").arg(&self.key).arg(field))?;
        Ok(found == Some(sha256(data)))
    }

    fn remove(&self, id: &str) -> Result<()> {
        self.call(redis::cmd("HDEL").arg(&self.key).arg(id).arg(format!("{id}{HASH}")))
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::time::Instant;

    use super::*;
    use crate::cache::tests::contract;

    /// The server for tests. CI has to have one; elsewhere the test is left out.
    fn server() -> Option<(String, Option<String>)> {
        let Ok(url) = std::env::var("REDIS_URL") else {
            assert!(std::env::var_os("CI").is_none(), "CI needs REDIS_URL");
            eprintln!("REDIS_URL is not set: Redis is not tested");
            return None;
        };
        let ca = std::env::var("REDIS_CA_FILE").ok();
        Some((url, ca.map(|path| std::fs::read_to_string(path).unwrap())))
    }

    #[test]
    fn redis_is_a_cache_and_installations_do_not_see_each_other() {
        let Some((url, ca)) = server() else { return };
        let prefix = format!("test-{}", uuid::Uuid::new_v4());
        let open = |prefix: &str, edge_key: &str| {
            Redis::new(&url, ca.as_deref(), prefix, edge_key).unwrap()
        };
        let others = [open(&prefix, "staging"), open(&format!("{prefix}-b"), "production")];
        for other in &others {
            other.write("a", b"theirs").unwrap();
        }
        contract(&|| Box::new(open(&prefix, "production")));
        // Damaged content under the right hash is only found by reading it.
        let cache = open(&prefix, "damaged");
        cache.write("a", b"right").unwrap();
        let damage = redis::cmd("HSET").arg(&cache.key).arg("a").arg("wrong").to_owned();
        cache.call::<()>(&damage).unwrap();
        assert!(cache.holds("a", b"right").unwrap() && !cache.has_exactly("a", b"right").unwrap());
        cache.remove("a").unwrap();
        // The contract ends with `keep` of nothing.
        for other in &others {
            assert_eq!(other.read("a").unwrap(), b"theirs");
            other.keep(&[]).unwrap();
        }
    }

    #[test]
    fn a_server_that_does_not_answer_costs_only_the_timeout() {
        // Accepts connections, because the system does that, and says nothing.
        let silent = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("redis://:secret@{}", silent.local_addr().unwrap());
        let mut cache = Redis::new(&url, None, "p", "k").unwrap();
        cache.timeout = Duration::from_millis(200);
        let start = Instant::now();
        let error = cache.ids().unwrap_err().to_string();
        cache.write("a", b"1").unwrap_err();
        assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
        assert!(!error.contains("secret"), "{error}");
    }

    #[test]
    fn a_server_that_is_gone_is_an_error() {
        // Nothing listens on the port that was just given back.
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let url = format!("redis://127.0.0.1:{port}");
        let cache = Redis::new(&url, None, "p", "k").unwrap();
        cache.ids().unwrap_err();
        cache.read("a").unwrap_err();
        cache.remove("a").unwrap_err();
    }

    #[test]
    fn the_password_is_never_shown() {
        let cache = Redis::new("rediss://user:secret@cache:6380/1", None, "p", "k").unwrap();
        assert_eq!(cache.address(), "cache:6380");
        for (url, ca) in [
            ("http://:secret@cache", None),
            ("redis://:secret@cache/x", None),
            // A certificate has no use without TLS.
            ("redis://:secret@cache", Some("x")),
        ] {
            let error = Redis::new(url, ca, "p", "k").err().expect(url);
            assert!(!format!("{error:#} {error:?}").contains("secret"), "{error:?}");
        }
    }

    #[test]
    fn the_name_of_the_hash_depends_on_the_installation() {
        let name = key("biatec-feature", "edge-key");
        assert!(name.starts_with("biatec-feature:") && !name.contains("edge-key"));
        assert_ne!(name, key("biatec-feature", "other-key"));
        assert_ne!(name, key("other", "edge-key"));
    }
}
