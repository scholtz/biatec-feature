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
    let said = error.to_string();
    match error.is_permanent() {
        _ if about_the_receiver(&said) => MailError::Recipient(said),
        true => MailError::Refused(said),
        false => MailError::Unavailable(said),
    }
}

/// By the enhanced status code of RFC 3463: the address (x.1.x) or the mailbox (x.2.x) of
/// the receiver. An answer without one counts against the provider.
fn about_the_receiver(said: &str) -> bool {
    said.split(|c: char| !c.is_ascii_digit() && c != '.').any(|code| {
        let mut parts = code.split('.');
        let (class, subject, detail) = (parts.next(), parts.next(), parts.next());
        matches!(class, Some("4" | "5"))
            && match (subject, detail) {
                // 7 and 8 are about the address of the sender.
                (Some("1"), Some(detail)) => !matches!(detail, "" | "7" | "8"),
                (Some("2"), Some(detail)) => !detail.is_empty(),
                _ => false,
            }
    })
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
        for said in ["permanent error (550): 5.1.1 no such user", "(450): 4.2.0 greylisted"] {
            assert!(about_the_receiver(said), "{said}");
        }
        for said in ["(550): 5.7.1 relaying denied", "(501): 5.1.7 bad sender", "(550): no"] {
            assert!(!about_the_receiver(said), "{said}");
        }
    }
}
