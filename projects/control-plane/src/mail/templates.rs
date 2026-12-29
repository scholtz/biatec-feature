//! The texts of messages: a subject and a body with `{placeholders}`, in every language.
//! Organizations can change them. A text is only filled in, never evaluated, so that nobody
//! can run anything with it, and the values that are filled in are escaped for the HTML.

use std::collections::HashMap;
use std::sync::LazyLock;

use crate::messages::languages;

pub const MAX_SUBJECT: usize = 200;
pub const MAX_BODY: usize = 5000;
/// Longest text of an organization that is not the operator's.
pub const MAX_RESTRICTED_BODY: usize = 1000;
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

/// The first word of the text that a mail program may make a link of: a web or e-mail address,
/// or the name of a host such as `example.com`.
pub fn address(text: &str) -> Option<&str> {
    text.split_whitespace().find(|word| is_address(word))
}

/// Characters that are not seen on their own, so that `evil.c?om` with one reads as a name.
fn hidden(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{300}'..='\u{36f}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
        | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}')
}

/// The usual character for a full-width one, which a mail program may read the same way.
fn narrow(c: char) -> char {
    match c {
        // These periods end sentences too.
        '\u{ff0e}' | '\u{ff61}' => '。',
        '\u{ff01}'..='\u{ff5e}' => char::from_u32(u32::from(c) - 0xfee0).unwrap_or(c),
        other => other,
    }
}

fn is_address(word: &str) -> bool {
    let word: String =
        word.chars().filter(|c| !hidden(*c)).map(narrow).flat_map(char::to_lowercase).collect();
    if ["://", "@", "www.", "mailto:"].iter().any(|part| word.contains(part)) {
        return true;
    }
    let numbers = |part: &str| {
        let parts: Vec<&str> = part.trim_matches('.').split('.').collect();
        parts.len() == 4 && parts.iter().all(|part| part.parse::<u8>().is_ok())
    };
    if word.split(|c: char| !c.is_ascii_digit() && c != '.').any(numbers) {
        return true;
    }
    let chars: Vec<char> = word.chars().collect();
    chars.windows(4).any(|w| match w[1] {
        // Also after an emoji or a letter with a mark.
        '.' => {
            (w[0] == '-' || !w[0].is_ascii_punctuation())
                && w[2].is_alphabetic()
                && w[3].is_alphabetic()
        }
        // Chinese and Japanese end a sentence with it, so only between Latin names.
        '。' => {
            (w[0] == '-' || w[0].is_ascii_alphanumeric())
                && w[2].is_ascii_alphabetic()
                && w[3].is_ascii_alphabetic()
        }
        _ => false,
    })
}

/// A value in which there is no address any more. Others may have chosen it, such as the name
/// of an organization. A period at its end goes too: the text may go on without a space.
fn defang(value: &str) -> String {
    let value = value.trim().trim_end_matches(['.', '。', '．', '｡']);
    if address(value).is_none() {
        return value.to_owned();
    }
    let value: String = value.chars().filter(|c| !hidden(*c)).map(narrow).collect();
    value.replace('@', " at ").replace(['.', '。', ':', '/'], " ")
}

/// What stands for a placeholder when a text is checked: the days are a number.
fn stand_in(placeholder: &str) -> &'static str {
    if placeholder == "days" { INVITATION_DAYS } else { "xx" }
}

/// Like `check`, for organizations that are not the operator's: their text goes to strangers
/// from the address of the service, so it is short and links nowhere but to the service.
pub fn check_restricted(kind: &Kind, text: &Text) -> Result<(), String> {
    check(kind, text)?;
    if text.body.chars().count() > MAX_RESTRICTED_BODY {
        return Err(format!("the text has at most {MAX_RESTRICTED_BODY} characters"));
    }
    if pieces(&text.subject).any(|piece| piece == Piece::Placeholder("link")) {
        return Err("{link} belongs in the text, not in the subject".into());
    }
    // As it reads with something filled in: `{organization}.com` is an address too.
    let values: Vec<(&str, &str)> =
        kind.placeholders.iter().map(|name| (*name, stand_in(name))).collect();
    let message = render(text, &values);
    match address(&message.subject).or_else(|| address(&message.text)) {
        Some(found) => {
            let found: String = found.chars().take(60).collect();
            Err(format!("web and e-mail addresses are not allowed, only {{link}}: {found}"))
        }
        None => Ok(()),
    }
}

/// The message to send or show, with its footer. When `restricted`, only the link is an
/// address, and a text that does not pass gives way to the one of the program.
pub fn compose(
    kind: &Kind,
    language: &str,
    text: &Text,
    values: &[(&str, &str)],
    restricted: bool,
) -> Rendered {
    let values: Vec<(&str, String)> = values
        .iter()
        .map(|(name, value)| match restricted && *name != "link" {
            true => (*name, defang(value)),
            false => (*name, (*value).to_owned()),
        })
        .collect();
    let values: Vec<(&str, &str)> = values.iter().map(|(n, v)| (*n, v.as_str())).collect();
    let value = |name: &str| values.iter().find(|(known, _)| *known == name).map_or("", |v| v.1);
    let mut message = render(text, &values);
    if restricted {
        // Values can make an address together with the text around them.
        let link = value("link");
        let rest = match link.is_empty() {
            true => message.text.clone(),
            false => message.text.replace(link, stand_in("link")),
        };
        let refused = check_restricted(kind, text).err().or_else(|| {
            let found = address(&message.subject).or_else(|| address(&rest));
            found.map(|_| "a filled in value makes an address".to_owned())
        });
        if let Some(reason) = refused {
            tracing::warn!(reason, "a text of an organization is not sent, the default is used");
            message = render(&default_text(kind, language), &values);
        }
    }
    with_footer(message, language, value("organization"), value("inviter"))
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
                let checked = check_restricted(kind, &written);
                assert!(checked.is_ok(), "{code} {}: {checked:?}", kind.name);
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
    fn addresses_are_found() {
        for written in [
            "see https://evil.example",
            "see evil.com",
            "EVIL.CO/login",
            "www.evil",
            "someone@evil",
            "mailto:x",
            "open 192.168.10.1 now",
            "evil。com",
            "пример.рф",
            "xn--e1afmkfd.xn--p1ai",
            "paypal1。com",
            "my-。com",
            "evil。ｃｏｍ",
            "ｅｖｉｌ．ｃｏｍ",
            "cafe\u{301}.com",
            "i\u{2764}.ws",
            "evil.c\u{ad}om",
            "evil\u{200b}.com",
        ] {
            assert!(address(written).is_some(), "{written}");
        }
        for plain in [
            "Acme s.r.o.",
            "Scholtz & Company, j.s.a.",
            "e.g. version 1.2.3",
            "Hello. Open it: {link}",
            "招待です。開いてください",
            "招待です．開いてください",
            "有効です。John さん",
        ] {
            assert_eq!(address(plain), None, "{plain}");
        }
    }

    #[test]
    fn a_restricted_organization_links_only_to_the_service() {
        for bad in [
            text("x", "{link} or evil.com"),
            text("Visit evil.com", "{link}"),
            text("x", "{link} {organization}.com"),
            text("x", "{link}@evil"),
            text("Join: {link}", "{link}"),
            text("x", "{link} 10.0.0.{days}"),
            text("x", &format!("{{link}} {}", "a".repeat(MAX_RESTRICTED_BODY))),
        ] {
            assert!(check(&INVITATION, &bad).is_ok(), "{bad:?}");
            assert!(check_restricted(&INVITATION, &bad).is_err(), "{bad:?}");
        }

        let link = "https://app.example/invitation#bfi_x";
        let values =
            [("organization", "pay.example.com"), ("inviter", "a@evil.com"), ("link", link)];
        let written = text("{organization}", "Hi from {inviter}: {link}");
        let message = compose(&INVITATION, "en", &written, &values, true);
        assert_eq!(message.subject, "pay example com");
        assert!(message.text.contains("Hi from a at evil com"), "{}", message.text);
        // The footer is of the service.
        let written_part = message.text.split("\n\n-- \n").next().unwrap_or_default();
        assert_eq!(address(&written_part.replace(link, "")), None, "{}", message.text);
        // The operator's organization is as before.
        let message = compose(&INVITATION, "en", &written, &values, false);
        assert_eq!(message.subject, "pay.example.com");

        // A period at the end of a name makes nothing of the words that follow.
        let written = text("Own", "{organization}の招待 {link}");
        let values = [("organization", "Acme Inc."), ("link", link)];
        assert_eq!(compose(&INVITATION, "ja", &written, &values, true).subject, "Own");

        // A text from before the rule, and one that values turn into an address.
        for (written, inviter) in [
            (text("Old", "evil.com {link}"), "Eva"),
            (text("Old", "paypal{inviter} {link}"), ".com"),
        ] {
            let values = [("organization", "Acme"), ("inviter", inviter), ("link", link)];
            let message = compose(&INVITATION, "en", &written, &values, true);
            assert_ne!(message.subject, "Old");
            assert!(message.text.contains(link) && !message.text.contains("evil.com"));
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
