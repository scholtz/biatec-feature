//! Messages by e-mail. The rest of the program knows only `Mailer`, so that the provider can
//! change, and tests read what would have been sent.

mod sendgrid;
mod smtp;
pub mod templates;

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;

pub use self::sendgrid::SendGrid;
pub use self::smtp::Smtp;

/// What a message needs to be sent. The texts are final.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mail {
    pub to: String,
    pub subject: String,
    pub text: String,
    pub html: String,
}

#[derive(Debug, thiserror::Error)]
pub enum MailError {
    #[error("the address is not valid")]
    Address,
    #[error("the provider refused the message: {0}")]
    Refused(String),
    /// Refused because of this one receiver.
    #[error("the provider refused the receiver: {0}")]
    Recipient(String),
    #[error("the provider cannot be reached: {0}")]
    Unavailable(String),
}

impl MailError {
    /// What went wrong, without the text of the provider: that often has the address of the
    /// receiver, which is not kept.
    pub fn class(&self) -> &'static str {
        match self {
            Self::Address => "address",
            Self::Refused(_) | Self::Recipient(_) => "refused",
            Self::Unavailable(_) => "unavailable",
        }
    }
}

#[async_trait]
pub trait Mailer: Send + Sync {
    /// Whether messages leave at all. Without it, the GUI does not offer to send them.
    fn enabled(&self) -> bool {
        true
    }

    async fn send(&self, mail: &Mail) -> Result<(), MailError>;

    /// Messages in a row that did not leave, as far as this process has seen.
    fn failures(&self) -> u32 {
        0
    }
}

/// Counts the messages that a provider does not take.
pub struct Watched {
    inner: Arc<dyn Mailer>,
    /// How many failed in a row, and when the last one did.
    failures: Mutex<(u32, Option<Instant>)>,
}

/// Failures that are further apart than this are not one outage.
const OUTAGE: Duration = Duration::from_secs(3600);
/// Longer than this, and a message did not leave. Shorter than any request waits for it, so
/// that a stalled provider is counted.
const PATIENCE: Duration = Duration::from_secs(18);

impl Watched {
    fn count(&self) -> std::sync::MutexGuard<'_, (u32, Option<Instant>)> {
        self.failures.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Zero when the last failure is long ago.
fn recent((failed, last): (u32, Option<Instant>)) -> u32 {
    match last {
        Some(last) if last.elapsed() < OUTAGE => failed,
        _ => 0,
    }
}

impl Watched {
    pub fn new(inner: Arc<dyn Mailer>) -> Self {
        Self { inner, failures: Mutex::default() }
    }
}

#[async_trait]
impl Mailer for Watched {
    fn enabled(&self) -> bool {
        self.inner.enabled()
    }

    async fn send(&self, mail: &Mail) -> Result<(), MailError> {
        let sent = tokio::time::timeout(PATIENCE, self.inner.send(mail))
            .await
            .unwrap_or_else(|_| Err(MailError::Unavailable("no answer in time".into())));
        match &sent {
            Ok(()) => *self.count() = (0, None),
            // Of one address, not of the provider.
            Err(MailError::Address | MailError::Recipient(_)) => {}
            Err(_) => {
                let mut count = self.count();
                *count = (recent(*count).saturating_add(1), Some(Instant::now()));
            }
        }
        sent
    }

    fn failures(&self) -> u32 {
        recent(*self.count())
    }
}

/// The default: nothing is sent.
pub struct Disabled;

#[async_trait]
impl Mailer for Disabled {
    fn enabled(&self) -> bool {
        false
    }

    async fn send(&self, _: &Mail) -> Result<(), MailError> {
        Err(MailError::Unavailable("no provider is set up".into()))
    }
}

/// Keeps what it is given, for tests.
#[derive(Default)]
pub struct Memory {
    sent: Mutex<Vec<Mail>>,
}

impl Memory {
    pub fn sent(&self) -> Vec<Mail> {
        self.sent.lock().unwrap().clone()
    }
}

#[async_trait]
impl Mailer for Memory {
    async fn send(&self, mail: &Mail) -> Result<(), MailError> {
        self.sent.lock().unwrap().push(mail.clone());
        Ok(())
    }
}

/// `MAIL_PROVIDER` and what it needs.
pub enum Provider {
    Smtp { url: String },
    SendGrid { key: String, url: String },
}

pub struct MailConfig {
    pub provider: Provider,
    /// `MAIL_FROM`
    pub from: String,
    /// `MAIL_FROM_NAME`
    pub name: Option<String>,
}

pub fn build(config: Option<MailConfig>) -> Result<Arc<dyn Mailer>, MailError> {
    Ok(match config {
        None => Arc::new(Disabled),
        Some(config) => {
            let sender = Sender::new(&config.from, config.name.as_deref())?;
            match config.provider {
                Provider::Smtp { url } => Arc::new(Smtp::new(&url, sender)?),
                Provider::SendGrid { key, url } => Arc::new(SendGrid::new(key, url, sender)?),
            }
        }
    })
}

/// Who the messages come from. Checked once, so that nothing in it can end a header.
#[derive(Debug, Clone)]
pub struct Sender {
    pub address: String,
    pub name: Option<String>,
}

impl Sender {
    pub fn new(address: &str, name: Option<&str>) -> Result<Self, MailError> {
        let name = name.map(str::trim).filter(|name| !name.is_empty());
        let clean = |text: &str| !text.chars().any(char::is_control);
        if !clean(address) || name.is_some_and(|name| !clean(name)) {
            return Err(MailError::Address);
        }
        Ok(Self { address: valid_address(address)?.to_owned(), name: name.map(str::to_owned) })
    }
}

/// A plain address `name@host`, with no name part and nothing that ends a header.
pub fn valid_address(address: &str) -> Result<&str, MailError> {
    let address = address.trim();
    let (local, host) = address.split_once('@').ok_or(MailError::Address)?;
    let fits = address.len() <= 254 && !local.is_empty() && local.len() <= 64;
    let plain = |part: &str| {
        part.chars().all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c))
            && !part.starts_with('.')
            && !part.ends_with('.')
            && !part.contains("..")
    };
    let label = |label: &str| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    };
    // The last label is a name: an address of numbers is not one.
    let host_ok = host.contains('.')
        && host.split('.').all(label)
        && host
            .rsplit('.')
            .next()
            .is_some_and(|last| last.chars().any(|c| c.is_ascii_alphabetic()));
    // Addresses with quotes or comments exist, and nobody needs them here.
    (fits && plain(local) && host_ok).then_some(address).ok_or(MailError::Address)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_plain() {
        for good in ["eva@example.com", "e.va+shop@mail.example.co.uk", " eva@example.com "] {
            assert!(valid_address(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "eva",
            "@example.com",
            "eva@example",
            "eva@@example.com",
            "ev a@example.com",
            "eva@example.com\r\nBcc: x@example.com",
            "Eva <eva@example.com>",
            "\"e@x\"@example.com",
            "eva..x@example.com",
            "eva@exa_mple.com",
            "eva@10.0.0.5",
            "eva@-x-.example.com",
            "a%victim.com@relay.example",
        ] {
            assert!(valid_address(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_sender_has_no_control_characters() {
        assert!(Sender::new("no-reply@example.com", Some("Biatec\nBcc: x")).is_err());
        assert!(Sender::new("no-reply@example.com", Some("Biatec Feature")).is_ok());
    }
}
