//! The texts of messages: a subject and a body with `{placeholders}`, in every language.
//! Organizations can change them. A text is only filled in, never evaluated, so that nobody
//! can run anything with it, and the values that are filled in are escaped for the HTML.

use std::collections::HashMap;
use std::sync::LazyLock;

use crate::messages::languages;

pub const MAX_SUBJECT: usize = 200;
pub const MAX_BODY: usize = 5000;
/// Longest value of a placeholder, so that a long name does not fill the message.
const MAX_VALUE: usize = 200;

/// One kind of message.
pub struct Kind {
    pub name: &'static str,
    /// What can be in `{}`.
    pub placeholders: &'static [&'static str],
    /// What the text must contain, or the message would be useless.
    pub required: &'static [&'static str],
}

pub const INVITATION: Kind = Kind {
    name: "invitation",
    placeholders: &["organization", "inviter", "role", "days", "link"],
    required: &["link"],
};

pub const KINDS: &[&Kind] = &[&INVITATION];

pub fn kind(name: &str) -> Option<&'static Kind> {
    KINDS.iter().copied().find(|kind| kind.name == name)
}

type Texts = HashMap<String, String>;

macro_rules! defaults {
    ($($code:literal)*) => {
        const FILES: &[(&str, &str)] =
            &[$(($code, include_str!(concat!("../../mail-templates/", $code, ".json")))),*];
    };
}
defaults! {
    "en" "ar" "cs" "de" "es" "fr" "hi" "id" "it" "ja" "ko" "pl" "pt" "ru" "sk" "tr" "zh"
}

static DEFAULTS: LazyLock<HashMap<&'static str, Texts>> = LazyLock::new(|| {
    let parse = |text| serde_json::from_str(text).expect("a test reads all files");
    FILES.iter().map(|(code, text)| (*code, parse(text))).collect()
});

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Text {
    pub subject: String,
    pub body: String,
}

/// The text of the program, English for a language that it does not have.
pub fn default_text(kind: &Kind, language: &str) -> Text {
    let texts = DEFAULTS.get(language).unwrap_or(&DEFAULTS["en"]);
    let get = |part: &str| texts.get(&format!("{}.{part}", kind.name)).cloned().unwrap_or_default();
    Text { subject: get("subject"), body: get("body") }
}

/// The days that an invitation is valid, as shown in the message.
pub const INVITATION_DAYS: &str = "7";

/// A line that the organization cannot change: who sends the message and that the text is theirs,
/// so that the service is not a way to send others' words in its name.
pub fn with_footer(
    mut message: Rendered,
    language: &str,
    organization: &str,
    inviter: &str,
) -> Rendered {
    let texts = DEFAULTS.get(language).unwrap_or(&DEFAULTS["en"]);
    let footer = texts.get("footer").cloned().unwrap_or_default();
    // In one pass: what is filled in is not read again.
    let mut filled = String::new();
    for piece in pieces(&footer) {
        match piece {
            Piece::Text(text) => filled += text,
            Piece::Placeholder("organization") => filled += &tidy(organization),
            Piece::Placeholder("inviter") => filled += &tidy(inviter),
            Piece::Placeholder(_) | Piece::Stray => {}
        }
    }
    let footer = filled;
    message.text = format!("{}\n\n-- \n{footer}", message.text);
    let html = format!("<hr>\n<p><small>{}</small></p></body></html>", escape(&footer));
    message.html = message.html.replace("</body></html>", &html);
    message
}

/// The language is one that the program has.
pub fn known_language(language: &str) -> bool {
    languages().any(|known| known == language)
}

/// Why a text of an organization is not accepted, or nothing.
pub fn check(kind: &Kind, text: &Text) -> Result<(), String> {
    let subject = text.subject.trim();
    if subject.is_empty() || text.body.trim().is_empty() {
        return Err("the subject and the text are required".into());
    }
    if subject.chars().count() > MAX_SUBJECT || text.body.chars().count() > MAX_BODY {
        return Err(format!(
            "the subject has at most {MAX_SUBJECT} and the text {MAX_BODY} characters"
        ));
    }
    if text.subject.chars().any(char::is_control)
        || text.body.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err("control characters are not allowed, and the subject is one line".into());
    }
    for part in [&text.subject, &text.body] {
        for piece in pieces(part) {
            match piece {
                Piece::Placeholder(name) if kind.placeholders.contains(&name) => {}
                Piece::Placeholder(name) => return Err(format!("{{{name}}} is not known here")),
                Piece::Stray => {
                    return Err("{ and } are only for placeholders such as {link}".into());
                }
                Piece::Text(_) => {}
            }
        }
    }
    for required in kind.required {
        if !pieces(&text.body).any(|piece| piece == Piece::Placeholder(required)) {
            return Err(format!("the text must contain {{{required}}}"));
        }
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum Piece<'a> {
    Text(&'a str),
    Placeholder(&'a str),
    /// A brace that is not part of a placeholder.
    Stray,
}

fn pieces(mut text: &str) -> impl Iterator<Item = Piece<'_>> {
    std::iter::from_fn(move || {
        if text.is_empty() {
            return None;
        }
        let Some(start) = text.find(['{', '}']) else {
            return Some(Piece::Text(std::mem::take(&mut text)));
        };
        if start > 0 {
            let (before, rest) = text.split_at(start);
            text = rest;
            return Some(Piece::Text(before));
        }
        // A placeholder is a name of letters between braces.
        let close = text.find('}').filter(|_| text.starts_with('{'));
        match close {
            Some(close)
                if text[1..close].chars().all(|c| c.is_ascii_lowercase() || c == '_')
                    && close > 1 =>
            {
                let name = &text[1..close];
                text = &text[close + 1..];
                Some(Piece::Placeholder(name))
            }
            _ => {
                text = &text[1..];
                Some(Piece::Stray)
            }
        }
    })
}

/// A finished message.
#[derive(Debug, PartialEq, Eq)]
pub struct Rendered {
    pub subject: String,
    pub text: String,
    pub html: String,
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

/// A value without line breaks or other control characters, and not too long.
fn tidy(value: &str) -> String {
    let one_line: String = value.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    one_line.trim().chars().take(MAX_VALUE).collect()
}

/// Fills in the values. `link` becomes a link in the HTML, which is made of the text, with
/// everything escaped: the characters of the text and of the values are never markup.
pub fn render(text: &Text, values: &[(&str, &str)]) -> Rendered {
    let value = |name: &str| values.iter().find(|(known, _)| *known == name).map(|(_, v)| *v);
    let plain = |part: &str| {
        let mut out = String::new();
        for piece in pieces(part) {
            match piece {
                Piece::Text(text) => out += text,
                Piece::Placeholder(name) if name == "link" => out += value(name).unwrap_or(""),
                Piece::Placeholder(name) => out += &tidy(value(name).unwrap_or("")),
                Piece::Stray => {}
            }
        }
        out
    };
    let mut html = String::new();
    for piece in pieces(&text.body) {
        match piece {
            Piece::Text(text) => html += &escape(text),
            Piece::Placeholder("link") => {
                let link = escape(value("link").unwrap_or(""));
                html += &format!("<a href=\"{link}\">{link}</a>");
            }
            Piece::Placeholder(name) => html += &escape(&tidy(value(name).unwrap_or(""))),
            Piece::Stray => {}
        }
    }
    let html = html.replace("\r\n", "\n");
    let paragraphs: Vec<String> = html
        .split("\n\n")
        .map(str::trim)
        .filter(|paragraph| !paragraph.is_empty())
        .map(|paragraph| format!("<p>{}</p>", paragraph.replace('\n', "<br>\n")))
        .collect();
    Rendered {
        subject: tidy(&plain(&text.subject)),
        text: plain(&text.body),
        html: format!("<!doctype html><html><body>{}</body></html>", paragraphs.join("\n")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(subject: &str, body: &str) -> Text {
        Text { subject: subject.into(), body: body.into() }
    }

    #[test]
    fn every_language_has_every_kind_with_its_placeholders() {
        for code in languages() {
            for kind in KINDS {
                let written = default_text(kind, code);
                assert!(check(kind, &written).is_ok(), "{code} {}", kind.name);
                for name in kind.placeholders {
                    let wanted = format!("{{{name}}}");
                    assert!(
                        written.subject.contains(&wanted) || written.body.contains(&wanted),
                        "{code} {}: {name}",
                        kind.name
                    );
                }
            }
        }
        assert_eq!(FILES.len(), languages().count());
        for code in languages() {
            let footer = DEFAULTS[code].get("footer").expect(code);
            assert!(footer.contains("{organization}") && footer.contains("{inviter}"), "{code}");
        }
    }

    #[test]
    fn the_footer_cannot_be_changed_or_made_into_markup() {
        let written = text("x", "{link}");
        let message = render(&written, &[("link", "https://x.example/#a")]);
        let message = with_footer(message, "en", "<b>Org</b>", "Jan");
        assert!(message.text.contains("Jan of <b>Org</b>"));
        assert!(message.html.contains("Jan of &lt;b&gt;Org&lt;/b&gt;"));
        assert!(message.html.ends_with("</body></html>"));
        let message = render(&written, &[("link", "x")]);
        let message = with_footer(message, "en", "{inviter}", "Jan");
        assert!(message.text.contains("Jan of {inviter}"), "{}", message.text);
    }

    #[test]
    fn what_is_not_a_known_placeholder_is_refused() {
        let ok = text("Invitation to {organization}", "Open {link}");
        assert!(check(&INVITATION, &ok).is_ok());
        for bad in [
            text("{unknown}", "{link}"),
            text("x", "no link here"),
            text("x", "{link} and {"),
            text("x", "{link} and {}"),
            text("x", "{link} {{organization}}"),
            text("line\nbreak", "{link}"),
            text("", "{link}"),
            text("x", &"{link}".repeat(1000)),
        ] {
            assert!(check(&INVITATION, &bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn values_are_filled_in_and_escaped() {
        let written = text(
            "{inviter} invites you",
            "Hi {inviter},\n\nopen {link}\n\n<b>{organization}</b> & co",
        );
        let values = [
            ("inviter", "Eva <script>alert(1)</script>\nBcc: x@example.com"),
            ("organization", "Acme \"A&B\""),
            ("link", "https://app.example/invitation#bfi_x"),
        ];
        let message = render(&written, &values);
        assert_eq!(message.subject, "Eva <script>alert(1)</script> Bcc: x@example.com invites you");
        assert!(!message.text.contains('\r') && message.text.contains("Hi Eva <script>"));
        assert!(!message.html.contains("<script>"), "{}", message.html);
        assert!(
            message.html.contains("&lt;script&gt;") && message.html.contains("&quot;A&amp;B&quot;")
        );
        assert!(message.html.contains("<a href=\"https://app.example/invitation#bfi_x\">"));
        // What the author wrote is text as well.
        assert!(message.html.contains("&lt;b&gt;"));
        assert_eq!(message.html.matches("<p>").count(), 3);
    }

    #[test]
    fn a_value_is_not_filled_in_again() {
        let message =
            render(&text("x", "{inviter} {link}"), &[("inviter", "{link}"), ("link", "L")]);
        assert_eq!(message.text, "{link} L");
    }
}
