use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::header::{CONTENT_TYPE, RETRY_AFTER};
use reqwest::{Client, redirect};

use super::target::{NotPublic, Public, Targets};

/// For the whole attempt.
const TIME: Duration = Duration::from_secs(15);
const TIME_TO_CONNECT: Duration = Duration::from_secs(5);

/// Not `Debug`, because the address can be a secret.
pub struct Message {
    pub organization: String,
    pub url: String,
    pub id: String,
    /// Of this attempt, in seconds since 1970.
    pub timestamp: i64,
    pub signature: String,
    pub body: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Status { status: u16, retry_after: Option<Duration> },
    Failed(Problem),
}

/// Why there was no answer. Whoever owns the webhook sees this, so it says nothing about the
/// network of the control plane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// Messages may not go there, or nobody knows the name.
    Address,
    Connection,
    Timeout,
    Other,
}

impl Problem {
    pub fn name(self) -> &'static str {
        match self {
            Self::Address => "address",
            Self::Connection => "connection",
            Self::Timeout => "timeout",
            Self::Other => "other",
        }
    }
}

#[async_trait]
pub trait Sender: Send + Sync {
    async fn send(&self, message: &Message) -> Answer;
}

/// Does not follow redirects, and does not read what the receiver answers.
pub struct Http {
    /// Reaches only public addresses.
    public: Client,
    private: Client,
    targets: Targets,
}

impl Http {
    pub fn new(targets: Targets) -> reqwest::Result<Self> {
        let client = || {
            Client::builder()
                .user_agent("Biatec-Feature-Webhooks")
                .redirect(redirect::Policy::none())
                .connect_timeout(TIME_TO_CONNECT)
                .timeout(TIME)
                .pool_max_idle_per_host(0)
        };
        // A proxy would resolve the names itself.
        let public = client().no_proxy().dns_resolver(Arc::new(Public)).build()?;
        Ok(Self { public, private: client().build()?, targets })
    }
}

#[async_trait]
impl Sender for Http {
    async fn send(&self, message: &Message) -> Answer {
        // The settings may have changed since it was stored. And a number as the host does not
        // go through the resolver.
        let Some(url) = self.targets.check(&message.organization, &message.url) else {
            return Answer::Failed(Problem::Address);
        };
        let client = match self.targets.allows_private(&message.organization) {
            true => &self.private,
            false => &self.public,
        };
        let request = client
            .post(url)
            .header(CONTENT_TYPE, "application/json")
            .header("webhook-id", &message.id)
            .header("webhook-timestamp", message.timestamp)
            .header("webhook-signature", &message.signature)
            .body(message.body.clone());
        match request.send().await {
            Ok(response) => {
                let retry_after = response.headers().get(RETRY_AFTER);
                let seconds = retry_after.and_then(|value| value.to_str().ok()?.parse().ok());
                let retry_after = seconds.map(Duration::from_secs);
                Answer::Status { status: response.status().as_u16(), retry_after }
            }
            Err(error) => Answer::Failed(problem(&error)),
        }
    }
}

fn problem(error: &reqwest::Error) -> Problem {
    let mut causes = std::iter::successors(error.source(), |cause| (*cause).source());
    if causes.any(|cause| cause.is::<NotPublic>()) {
        Problem::Address
    } else if error.is_timeout() {
        Problem::Timeout
    } else if error.is_connect() {
        Problem::Connection
    } else {
        Problem::Other
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    /// Answers once, and returns the request.
    async fn receiver(answer: &'static str) -> (String, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://localhost:{}/hook", listener.local_addr().unwrap().port());
        let request = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = vec![];
            while !request.ends_with(b"{}") {
                assert!(stream.read_buf(&mut request).await.unwrap() > 0);
            }
            stream.write_all(answer.as_bytes()).await.unwrap();
            String::from_utf8(request).unwrap()
        });
        (url, request)
    }

    fn sender(private: bool) -> Http {
        let _ = crate::tls_provider().install_default();
        Http::new(Targets { private }).unwrap()
    }

    fn message(url: &str) -> Message {
        let (id, signature) = ("msg_1".into(), "v1,x".into());
        let organization = crate::auth::OPERATOR.into();
        Message { organization, url: url.into(), id, timestamp: 12, signature, body: "{}".into() }
    }

    #[tokio::test]
    async fn messages_have_the_headers_of_the_standard() {
        let answer = "HTTP/1.1 503 x\r\nretry-after: 30\r\ncontent-length: 0\r\n\r\n";
        let (url, request) = receiver(answer).await;
        let expected = Answer::Status { status: 503, retry_after: Some(Duration::from_secs(30)) };
        assert_eq!(sender(true).send(&message(&url)).await, expected);
        let request = request.await.unwrap();
        assert!(request.starts_with("POST /hook "), "{request}");
        for header in ["webhook-id: msg_1", "webhook-timestamp: 12", "webhook-signature: v1,x"] {
            assert!(request.contains(header), "{request}");
        }
    }

    #[tokio::test]
    async fn redirects_are_not_followed() {
        let answer = "HTTP/1.1 302 x\r\nlocation: http://localhost:1/\r\n\
            retry-after: Fri, 31 Dec 1999 23:59:59 GMT\r\ncontent-length: 0\r\n\r\n";
        let (url, _request) = receiver(answer).await;
        let expected = Answer::Status { status: 302, retry_after: None };
        assert_eq!(sender(true).send(&message(&url)).await, expected);
    }

    #[tokio::test]
    async fn problems_have_names() {
        let private = Answer::Failed(Problem::Address);
        assert_eq!(sender(false).send(&message("https://127.0.0.1/")).await, private);
        // The name is fine, but not where it leads.
        assert_eq!(sender(false).send(&message("https://localhost/")).await, private);
        assert_eq!(sender(false).send(&message("https://nobody.invalid/")).await, private);
        let stranger = Message { organization: "acme".into(), ..message("https://localhost/") };
        assert_eq!(sender(true).send(&stranger).await, private);
        let closed = Answer::Failed(Problem::Connection);
        assert_eq!(sender(true).send(&message("http://127.0.0.1:1/")).await, closed);
    }
}
