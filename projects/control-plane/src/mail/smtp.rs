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
    // 550, 551 and 553 are about the mailbox of the receiver.
    let mailbox = error.status().is_some_and(|code| matches!(u16::from(code), 550 | 551 | 553));
    match error.is_permanent() {
        true if mailbox => MailError::Recipient(error.to_string()),
        true => MailError::Refused(error.to_string()),
        false => MailError::Unavailable(error.to_string()),
    }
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
