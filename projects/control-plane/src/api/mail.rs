//! The texts of the messages that an organization sends. Its administrators change them, per
//! language. What an organization has not changed is the text of the program.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::Body;
use crate::App;
use crate::auth::{OPERATOR, Permission, Principal};
use crate::change::{AuditEntry, audit};
use crate::db::{NewTemplate, TemplateRecord, Transaction};
use crate::error::{Error, Result};
use crate::mail::templates::{self, Kind, Text};
use crate::messages::{Message, languages};

#[derive(Serialize)]
struct Template {
    kind: &'static str,
    language: &'static str,
    subject: String,
    body: String,
    /// The organization has changed it.
    custom: bool,
    /// It is changed, but the text of the program is sent: it does not pass the rules.
    ignored: bool,
}

#[derive(Serialize)]
pub struct Templates {
    /// Whether this installation can send messages at all.
    enabled: bool,
    /// What can be in `{}`, for each kind.
    placeholders: Value,
    templates: Vec<Template>,
    /// The texts can hold no address, and are at most `max_body` characters.
    restricted: bool,
    max_body: usize,
}

pub async fn list(State(app): State<App>, principal: Principal) -> Result<Json<Templates>> {
    principal.require_permission(Permission::OrganizationManage, None, None)?;
    let custom = app.db.templates(&principal.organization).await?;
    let mut all = Vec::new();
    for kind in templates::KINDS {
        for language in languages() {
            let own = custom.iter().find(|t| t.kind == kind.name && t.language == language);
            let text = match own {
                Some(own) => Text { subject: own.subject.clone(), body: own.body.clone() },
                None => templates::default_text(kind, language),
            };
            let custom = own.is_some();
            let ignored = custom
                && restricted(&principal.organization)
                && templates::check_restricted(kind, &text).is_err();
            let Text { subject, body } = text;
            all.push(Template { kind: kind.name, language, subject, body, custom, ignored });
        }
    }
    let placeholders =
        templates::KINDS.iter().map(|k| (k.name, k.placeholders)).collect::<Vec<_>>();
    Ok(Json(Templates {
        enabled: app.mailer.enabled(),
        placeholders: json!(placeholders.into_iter().collect::<std::collections::BTreeMap<_, _>>()),
        templates: all,
        restricted: restricted(&principal.organization),
        max_body: match restricted(&principal.organization) {
            true => templates::MAX_RESTRICTED_BODY,
            false => templates::MAX_BODY,
        },
    }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewText {
    /// One line.
    subject: String,
    /// Placeholders in `{}` are filled in: see the list of the kind.
    body: String,
}

fn which(kind: &str, language: &str) -> Result<&'static Kind> {
    let kind = templates::kind(kind).ok_or(Error::NotFound(Message::ItemNotFound))?;
    if !templates::known_language(language) {
        return Err(Error::NotFound(Message::ItemNotFound));
    }
    Ok(kind)
}

/// Whether the texts of the organization are limited, as its number of messages is.
pub fn restricted(organization: &str) -> bool {
    organization != OPERATOR
}

fn checked(kind: &Kind, body: NewText, organization: &str) -> Result<Text> {
    let text = Text {
        subject: body.subject.trim().to_owned(),
        body: body.body.replace("\r\n", "\n").replace('\r', "\n"),
    };
    let check = match restricted(organization) {
        true => templates::check_restricted,
        false => templates::check,
    };
    check(kind, &text)
        .map_err(|detail| Error::Invalid(Message::InvalidBody { detail: detail.into() }))?;
    Ok(text)
}

pub async fn save(
    State(app): State<App>,
    principal: Principal,
    Path((kind, language)): Path<(String, String)>,
    Body(body): Body<NewText>,
) -> Result<StatusCode> {
    principal.require_permission(Permission::OrganizationManage, None, None)?;
    let known = which(&kind, &language)?;
    let text = checked(known, body, &principal.organization)?;
    let template = NewTemplate {
        organization: &principal.organization,
        kind: known.name,
        language: &language,
        subject: &text.subject,
        body: &text.body,
        updated_by: &principal.name,
    };
    let mut tx = app.db.begin().await?;
    principal.still_permitted(&mut *tx, Permission::OrganizationManage, None, None).await?;
    tx.save_template(&template).await?;
    let after = Some(json!({ "subject": text.subject, "body": text.body }));
    record(&mut *tx, &principal, "mail_template.update", &format!("{kind}/{language}"), after)
        .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn reset(
    State(app): State<App>,
    principal: Principal,
    Path((kind, language)): Path<(String, String)>,
) -> Result<StatusCode> {
    principal.require_permission(Permission::OrganizationManage, None, None)?;
    which(&kind, &language)?;
    let mut tx = app.db.begin().await?;
    principal.still_permitted(&mut *tx, Permission::OrganizationManage, None, None).await?;
    if !tx.delete_template(&principal.organization, &kind, &language).await? {
        return Err(Error::NotFound(Message::ItemNotFound));
    }
    record(&mut *tx, &principal, "mail_template.revoke", &format!("{kind}/{language}"), None)
        .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn record(
    tx: &mut dyn Transaction,
    principal: &Principal,
    action: &str,
    target: &str,
    after: Option<Value>,
) -> Result<()> {
    let entry = AuditEntry {
        organization: Some(&principal.organization),
        actor: &principal.name,
        action,
        target,
        after,
        ..Default::default()
    };
    audit(tx, entry).await
}

#[derive(Serialize)]
pub struct Preview {
    subject: String,
    text: String,
    html: String,
}

/// Shows the message with example values, for a text that is not saved. Nothing is sent.
pub async fn preview(
    State(app): State<App>,
    principal: Principal,
    Path((kind, language)): Path<(String, String)>,
    Body(body): Body<NewText>,
) -> Result<Json<Preview>> {
    principal.require_permission(Permission::OrganizationManage, None, None)?;
    let known = which(&kind, &language)?;
    let text = checked(known, body, &principal.organization)?;
    let role = Message::RoleEditor.in_language(&language);
    // The name that the invitee sees.
    let organization = app.db.begin().await?.organization(&principal.organization).await?.name;
    let values = [
        ("organization", organization.as_str()),
        ("inviter", "Eva Example"),
        ("role", role.as_str()),
        ("days", "7"),
        ("link", "https://feature.example/invitation#bfi_example"),
    ];
    let restricted = restricted(&principal.organization);
    let message = templates::compose(known, &language, &text, &values, restricted);
    Ok(Json(Preview { subject: message.subject, text: message.text, html: message.html }))
}

/// The text to use for a message: the one of the organization, or the one of the program.
pub async fn text_for(app: &App, organization: &str, kind: &Kind, language: &str) -> Result<Text> {
    let language = if templates::known_language(language) { language } else { "en" };
    let own: Option<TemplateRecord> = app.db.template(organization, kind.name, language).await?;
    Ok(match own {
        Some(own) => Text { subject: own.subject, body: own.body },
        None => templates::default_text(kind, language),
    })
}
