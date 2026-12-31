use async_trait::async_trait;
use lettre::message::header::ContentType;
use lettre::message::{Mailbox, MultiPart, SinglePart};
use lettre::transport::smtp::Error as SmtpError;
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};

use super::{Mail, MailError, Mailer, Sender, valid_address};

/// Sends through an SMTP server: `smtp://user:password@host:587?tls=required` or
/// `smtps://user:password@host:465`. Without `tls`, the connection is not encrypted.
pub struct Smtp {
    transport: AsyncSmtpTransport<Tokio1Executor>,
    from: Mailbox,
}

impl Smtp {
    pub fn new(url: &str, sender: Sender) -> Result<Self, MailError> {
        // The address can contain the password, so it is not part of any error.
        let transport = AsyncSmtpTransport::<Tokio1Executor>::from_url(url)
            .map_err(|_| {
                MailError::Unavailable("the address of the SMTP server is not valid".into())
            })?
            .timeout(Some(std::time::Duration::from_secs(15)))
            .build();
        let from =
            Mailbox::new(sender.name, sender.address.parse().map_err(|_| MailError::Address)?);
        Ok(Self { transport, from })
    }
}

fn failure(error: SmtpError) -> MailError {
    // The text of the server says why, and holds no secret of ours.
    let answer = std::error::Error::source(&error).map(ToString::to_string).unwrap_or_default();
    let said = error.to_string();
    match error.is_permanent() {
        _ if about_the_receiver(&answer) => MailError::Recipient(said),
        true => MailError::Refused(said),
        false => MailError::Unavailable(said),
    }
}

/// By the enhanced status code of RFC 3463 that starts the answer. Only codes that relays do
/// not also use for the sender or for themselves. Anything else counts against the provider.
fn about_the_receiver(answer: &str) -> bool {
    matches!(
        answer.split_whitespace().next(),
        Some(
            "5.1.1"
                | "5.1.2"
                | "5.1.3"
                | "5.1.6"
                | "5.1.10"
                | "5.2.1"
                | "4.1.1"
                | "4.1.2"
                | "4.2.0"
                | "4.2.2"
        )
    )
}

#[async_trait]
impl Mailer for Smtp {
    async fn send(&self, mail: &Mail) -> Result<(), MailError> {
        let to = valid_address(&mail.to)?.parse().map_err(|_| MailError::Address)?;
        // The subject has no line break: the builder encodes it as a header.
        let message = Message::builder()
            .from(self.from.clone())
            .to(Mailbox::new(None, to))
            .subject(mail.subject.replace(['\r', '\n'], " "))
            .multipart(
                MultiPart::alternative()
                    .singlepart(
                        SinglePart::builder()
                            .header(ContentType::TEXT_PLAIN)
                            .body(mail.text.clone()),
                    )
                    .singlepart(
                        SinglePart::builder()
                            .header(ContentType::TEXT_HTML)
                            .body(mail.html.clone()),
                    ),
            )
            .map_err(|error| MailError::Refused(error.to_string()))?;
        self.transport.send(message).await.map(|_| ()).map_err(failure)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusals_of_one_receiver_are_told_apart() {
        for answer in ["5.1.1 no such user", "4.2.0 greylisted", "4.2.2 mailbox full"] {
            assert!(about_the_receiver(answer), "{answer}");
        }
        for answer in [
            "5.7.1 Client host [5.2.14.3] blocked",
            "5.2.252 SendAsDenied",
            "5.1.7 bad sender",
            "no such user",
        ] {
            assert!(!about_the_receiver(answer), "{answer}");
        }
    }
}
