//! The saved copy in Redis, for containers without a disk that outlives them.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, KeyInit, Mac};
use redis::aio::MultiplexedConnection;
use serde_json::{Value, json};
use sha2::Sha256;

use crate::copy::{Content, CopyStore, DELETIONS, Saved, saved, sha256_hex};
use crate::options::trim;
use crate::provider::Clock;
use crate::source::Snapshot;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(1);
const DEFAULT_PREFIX: &str = "biatec:feature:copy:";

/// The three commands that the copy needs. [`RedisConnection`] has them; an application with a
/// client of its own implements them for it.
#[async_trait]
pub trait RedisCommands: Send + Sync {
    async fn get(&self, key: &str) -> Result<Option<String>, String>;
    /// With `expire`, Redis deletes the key after that time.
    async fn set(&self, key: &str, value: &str, expire: Option<Duration>) -> Result<(), String>;
    async fn del(&self, key: &str) -> Result<(), String>;
    /// Closes the connection. A later command opens it again.
    async fn close(&self) {}
}

#[derive(Clone)]
enum Server {
    Url(String),
    Client(Arc<dyn RedisCommands>),
}

#[derive(Clone)]
pub struct RedisOptions {
    server: Server,
    /// What the names of the keys in Redis begin with. Default `biatec:feature:copy:`.
    pub prefix: String,
    /// Longest time for the connection or for one command. Default 1 s.
    pub timeout: Duration,
}

impl RedisOptions {
    fn with(server: Server) -> Self {
        Self { server, prefix: DEFAULT_PREFIX.to_owned(), timeout: DEFAULT_TIMEOUT }
    }

    /// A `redis://` or `rediss://` address. The provider connects by itself.
    pub fn url(url: impl Into<String>) -> Self {
        Self::with(Server::Url(url.into()))
    }

    /// A client of the application. The provider does not close it.
    pub fn client(client: Arc<dyn RedisCommands>) -> Self {
        Self::with(Server::Client(client))
    }
}

/// A connection that is opened when it is needed. Commands are not queued while there is none.
pub struct RedisConnection {
    url: String,
    timeout: Duration,
    connection: tokio::sync::Mutex<Option<MultiplexedConnection>>,
}

impl RedisConnection {
    pub fn new(url: impl Into<String>, timeout: Duration) -> Self {
        Self { url: url.into(), timeout, connection: tokio::sync::Mutex::new(None) }
    }

    async fn run<T: redis::FromRedisValue>(&self, command: redis::Cmd) -> Result<T, String> {
        let slow = || format!("Redis did not answer within {} ms", self.timeout.as_millis());
        let mut connection = {
            let mut kept = self.connection.lock().await;
            match &*kept {
                Some(connection) => connection.clone(),
                None => {
                    let client =
                        redis::Client::open(self.url.as_str()).map_err(|e| e.to_string())?;
                    let opened = tokio::time::timeout(
                        self.timeout,
                        client.get_multiplexed_async_connection(),
                    )
                    .await
                    .map_err(|_| slow())?
                    .map_err(|e| e.to_string())?;
                    kept.insert(opened).clone()
                }
            }
        };
        let answer: Result<T, String> =
            match tokio::time::timeout(self.timeout, command.query_async(&mut connection)).await {
                Ok(answer) => answer.map_err(|e| e.to_string()),
                Err(_) => Err(slow()),
            };
        if answer.is_err() {
            // The next command connects anew.
            *self.connection.lock().await = None;
        }
        answer
    }
}

#[async_trait]
impl RedisCommands for RedisConnection {
    async fn get(&self, key: &str) -> Result<Option<String>, String> {
        let mut command = redis::cmd("GET");
        command.arg(key);
        self.run(command).await
    }

    async fn set(&self, key: &str, value: &str, expire: Option<Duration>) -> Result<(), String> {
        let mut command = redis::cmd("SET");
        command.arg(key).arg(value);
        if let Some(expire) = expire {
            command.arg("PX").arg(expire.as_millis().max(1) as u64);
        }
        self.run(command).await
    }

    async fn del(&self, key: &str) -> Result<(), String> {
        let mut command = redis::cmd("DEL");
        command.arg(key);
        self.run(command).await
    }

    async fn close(&self) {
        *self.connection.lock().await = None;
    }
}

/// The last flags in Redis. The name of the key tells the edge, the project and the SDK key;
/// only hashes of them are kept. The content is signed with the SDK key, which is not in Redis,
/// so that somebody who can only write to Redis cannot change the flags. Every command has a time
/// limit, and no failure of Redis reaches the application.
pub struct RedisCopy {
    client: Arc<dyn RedisCommands>,
    /// A client that this made is closed with the copy.
    own: bool,
    /// Which Redis and which key, for the deletions that are still to be done.
    memory: String,
    name: String,
    id: String,
    key: String,
    timeout: Duration,
    max_age: Option<Duration>,
    clock: Arc<dyn Clock>,
}

impl RedisCopy {
    /// `source` is what [`crate::copy_source`] gives, and `key` the SDK key, which signs the
    /// content and is never stored.
    pub fn new(
        options: &RedisOptions,
        source: &str,
        key: &str,
        max_age: Option<Duration>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let id = sha256_hex(source);
        let name = format!("{}{id}", options.prefix);
        let (client, own, server) = match &options.server {
            Server::Url(url) => {
                let client: Arc<dyn RedisCommands> =
                    Arc::new(RedisConnection::new(url.clone(), options.timeout));
                (client, true, url.clone())
            }
            Server::Client(client) => (client.clone(), false, format!("{:p}", Arc::as_ptr(client))),
        };
        let memory = format!("redis\n{server}\n{name}");
        let key = trim(key).to_owned();
        Self { client, own, memory, name, id, key, timeout: options.timeout, max_age, clock }
    }

    fn signature(&self, body: &str) -> Hmac<Sha256> {
        let mut mac = Hmac::<Sha256>::new_from_slice(self.key.as_bytes())
            .expect("HMAC takes a key of any length");
        mac.update(body.as_bytes());
        mac
    }

    /// A command of the client, also one of the application, within the time limit.
    async fn within<T>(
        &self,
        command: impl Future<Output = Result<T, String>> + Send,
    ) -> Result<T, String> {
        // Connecting and the command have a limit each.
        tokio::time::timeout(self.timeout.saturating_mul(2), command)
            .await
            .unwrap_or_else(|_| Err("Redis did not answer in time".to_owned()))
    }

    fn parse(&self, text: &str) -> Option<Saved> {
        let value: Value = serde_json::from_str(text).ok()?;
        let (body, mac) = (value["body"].as_str()?, value["mac"].as_str()?);
        if value["version"] != 1 {
            return None;
        }
        let mac = STANDARD.decode(mac).ok()?;
        if self.signature(body).verify_slice(&mac).is_err() {
            log::warn!(
                "Biatec Feature: the copy of the flags in Redis was not written with this key"
            );
            return None;
        }
        saved(&serde_json::from_str(body).ok()?, &self.id)
    }
}

#[async_trait]
impl CopyStore for RedisCopy {
    async fn read(&self) -> Option<Saved> {
        let result = async {
            // A copy that had to be deleted is not used: it is deleted now, if it is not gone.
            if let Some(wanted) = DELETIONS.of(&self.memory) {
                self.within(self.client.del(&self.name)).await?;
                DELETIONS.done(&self.memory, Some(wanted));
                return Ok(None);
            }
            self.within(self.client.get(&self.name)).await
        }
        .await;
        match result {
            Ok(text) => self.parse(&text?),
            Err(e) => {
                log::warn!("Biatec Feature: the copy of the flags cannot be read from Redis: {e}");
                None
            }
        }
    }

    async fn write(&self, snapshot: &Snapshot) -> Result<(), String> {
        let body = serde_json::to_string(&Content {
            id: &self.id,
            flags: &snapshot.flags,
            context: snapshot.context.as_ref(),
            saved_at: self.clock.now_ms(),
        })
        .map_err(|e| e.to_string())?;
        let mac = STANDARD.encode(self.signature(&body).finalize().into_bytes());
        let value = json!({ "version": 1, "body": body, "mac": mac }).to_string();
        let expire = self.max_age.filter(|age| !age.is_zero());
        // A deletion that is asked for while this is written still counts.
        let replaced = DELETIONS.of(&self.memory);
        self.within(self.client.set(&self.name, &value, expire)).await?;
        DELETIONS.done(&self.memory, replaced);
        Ok(())
    }

    async fn clear(&self) {
        let wanted = DELETIONS.want(&self.memory);
        match self.within(self.client.del(&self.name)).await {
            Ok(()) => DELETIONS.done(&self.memory, Some(wanted)),
            Err(e) => {
                log::warn!("Biatec Feature: the copy of the flags was not deleted from Redis: {e}");
            }
        }
    }

    async fn close(&self) {
        if self.own {
            self.client.close().await;
        }
    }
}
