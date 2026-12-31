use std::time::Duration;

use async_trait::async_trait;
use serde_json::json;

use super::{Mail, MailError, Mailer, Sender, valid_address};

/// Sends through the v3 API of SendGrid.
pub struct SendGrid {
    client: reqwest::Client,
    url: String,
    key: String,
    from: Sender,
}

impl SendGrid {
    /// `url` is the address of the API, `https://api.sendgrid.com` or the one of the region.
    pub fn new(key: String, url: String, from: Sender) -> Result<Self, MailError> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            // The key must not go to another address.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| MailError::Unavailable(error.to_string()))?;
        let url = format!("{}/v3/mail/send", url.trim_end_matches('/'));
        Ok(Self { client, url, key, from })
    }

    fn body(&self, mail: &Mail) -> Result<serde_json::Value, MailError> {
        let to = valid_address(&mail.to)?;
        let mut from = json!({ "email": self.from.address });
        if let Some(name) = &self.from.name {
            from["name"] = json!(name);
        }
        Ok(json!({
            "personalizations": [{ "to": [{ "email": to }] }],
            "from": from,
            "subject": mail.subject.replace(['\r', '\n'], " "),
            // The plain text comes first, as the API demands.
            "content": [
                { "type": "text/plain", "value": mail.text },
                { "type": "text/html", "value": mail.html },
            ],
            // Links in the message are the ones of this program, and are not to be rewritten.
            "tracking_settings": {
                "click_tracking": { "enable": false },
                "open_tracking": { "enable": false },
            },
        }))
    }
}

#[async_trait]
impl Mailer for SendGrid {
    async fn send(&self, mail: &Mail) -> Result<(), MailError> {
        let request = self.client.post(&self.url).bearer_auth(&self.key).json(&self.body(mail)?);
        let answer = request
            .send()
            .await
            .map_err(|error| MailError::Unavailable(error.without_url().to_string()))?;
        let status = answer.status();
        if status.is_success() {
            return Ok(());
        }
        let said = answer.text().await.unwrap_or_default();
        let said: String = said.chars().take(300).collect();
        // Limits and failures of the service pass, a wrong key or message does not.
        match status.as_u16() {
            429 | 500..=599 => Err(MailError::Unavailable(format!("{status}: {said}"))),
            // The message itself, and of it only the receiver changes from one to the next.
            400 => Err(MailError::Recipient(format!("{status}: {said}"))),
            _ => Err(MailError::Refused(format!("{status}: {said}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_request_follows_the_api() {
        let _ = crate::tls_provider().install_default();
        let sender = Sender::new("no-reply@example.com", Some("Biatec")).unwrap();
        let sendgrid = SendGrid::new("key".into(), "https://api.sendgrid.com/".into(), sender);
        let sendgrid = sendgrid.unwrap();
        assert_eq!(sendgrid.url, "https://api.sendgrid.com/v3/mail/send");
        let mail = Mail {
            to: "eva@example.com".into(),
            subject: "A\r\nBcc: x@example.com".into(),
            text: "text".into(),
            html: "<p>html</p>".into(),
        };
        let body = sendgrid.body(&mail).unwrap();
        assert_eq!(body["personalizations"][0]["to"][0]["email"], "eva@example.com");
        assert_eq!(body["subject"], "A  Bcc: x@example.com");
        assert_eq!(body["content"][0]["type"], "text/plain");
        let other = Mail { to: "eva@example.com\r\nBcc: x@example.com".into(), ..mail };
        assert!(sendgrid.body(&other).is_err());
    }
}
