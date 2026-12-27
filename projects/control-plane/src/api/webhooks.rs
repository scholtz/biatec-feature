//! Webhooks of an organization. Only its administrators see them, because an address can be a
//! secret and the messages tell about all projects.

use std::collections::BTreeSet;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use reqwest::Url;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{Body, created};
use crate::App;
use crate::auth::{Permission, Principal};
use crate::change::{AuditEntry, audit, name};
use crate::db::{
    DeliveryRecord, NewWebhook as WebhookToInsert, Transaction, WebhookRecord, WebhookSettings,
};
use crate::error::{Error, Result};
use crate::limits::{self, Limit};
use crate::messages::Message;
use crate::webhooks::{self, Category, Targets};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewWebhook {
    name: String,
    /// Gets a POST request for each change. It has to start with https://.
    url: String,
    /// Kinds of changes. Omit for all.
    #[serde(default)]
    events: BTreeSet<Category>,
    /// Keys of projects. Omit for all, and for changes that belong to no project.
    #[serde(default)]
    projects: BTreeSet<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WebhookUpdate {
    name: Option<String>,
    url: Option<String>,
    /// An empty list stands for all.
    events: Option<BTreeSet<Category>>,
    /// An empty list stands for all.
    projects: Option<BTreeSet<String>>,
    /// Changes are not kept for a webhook that is turned off.
    enabled: Option<bool>,
}

fn valid_url(targets: Targets, organization: &str, url: &str) -> Result<String> {
    let url = url.trim();
    targets.check(organization, url).ok_or(Error::Invalid(Message::WebhookUrlInvalid))?;
    Ok(url.to_owned())
}

fn names(events: BTreeSet<Category>) -> Result<Vec<String>> {
    events.into_iter().map(name).collect()
}

/// Those in `stored` may have been deleted meanwhile, which must not keep anybody from changing
/// something else.
async fn own_projects(
    tx: &mut dyn Transaction,
    organization: &str,
    projects: BTreeSet<String>,
    stored: &[String],
) -> Result<Vec<String>> {
    for project in projects.iter().filter(|project| !stored.contains(project)) {
        if tx.owner_of(project).await?.as_deref() != Some(organization) {
            let project = project.as_str().into();
            return Err(Error::NotFound(Message::ProjectNotFound { project }));
        }
    }
    Ok(projects.into_iter().collect())
}

/// For the audit log. The rest of the address can be a secret.
fn summary(webhook: &WebhookSettings<'_>) -> Value {
    let url = Url::parse(webhook.url).ok();
    json!({
        "host": url.as_ref().and_then(|url| url.host_str()),
        "events": webhook.events,
        "projects": webhook.projects,
        "enabled": webhook.enabled,
    })
}

pub async fn list(
    State(app): State<App>,
    principal: Principal,
) -> Result<Json<Vec<WebhookRecord>>> {
    principal.require_permission(Permission::WebhooksManage, None, None)?;
    Ok(Json(app.db.webhooks(&principal.organization).await?))
}

pub async fn deliveries(
    State(app): State<App>,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Json<Vec<DeliveryRecord>>> {
    principal.require_permission(Permission::WebhooksManage, None, None)?;
    let organization = &principal.organization;
    if !app.db.webhooks(organization).await?.iter().any(|webhook| webhook.id == id) {
        return Err(Error::NotFound(Message::ItemNotFound));
    }
    Ok(Json(app.db.deliveries(organization, id).await?))
}

pub async fn create(
    State(app): State<App>,
    principal: Principal,
    Body(body): Body<NewWebhook>,
) -> Result<Response> {
    principal.require_permission(Permission::WebhooksManage, None, None)?;
    let organization = &principal.organization;
    let label = super::valid_name(&body.name)?;
    let url = valid_url(app.webhook_targets, organization, &body.url)?;
    let events = names(body.events)?;
    let mut tx = app.db.begin().await?;
    limits::lock(&mut *tx, organization, None).await?;
    principal.still_permitted(&mut *tx, Permission::WebhooksManage, None, None).await?;
    let projects = own_projects(&mut *tx, organization, body.projects, &[]).await?;
    let settings = WebhookSettings {
        name: label,
        url: &url,
        events: &events,
        projects: &projects,
        enabled: true,
    };
    let after = summary(&settings);
    let (id, secret) = (Uuid::new_v4(), webhooks::new_secret());
    let created_by = &principal.name;
    let webhook = WebhookToInsert { id, organization, settings, secret: &secret, created_by };
    tx.insert_webhook(&webhook).await?;
    limits::in_organization(&mut *tx, organization, Limit::Webhooks).await?;
    let entry = AuditEntry {
        organization: Some(organization),
        actor: &principal.name,
        action: "webhook.create",
        target: label,
        after: Some(after),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    Ok(created(json!({ "id": id, "secret": secret })))
}

pub async fn update(
    State(app): State<App>,
    principal: Principal,
    Path(id): Path<Uuid>,
    Body(body): Body<WebhookUpdate>,
) -> Result<StatusCode> {
    principal.require_permission(Permission::WebhooksManage, None, None)?;
    let organization = &principal.organization;
    let mut tx = app.db.begin().await?;
    limits::lock(&mut *tx, organization, None).await?;
    principal.still_permitted(&mut *tx, Permission::WebhooksManage, None, None).await?;
    let old = tx.webhook(organization, id).await?;
    // Works also at the limit of a day, like turning off a flag.
    let turns_off = old.enabled
        && matches!(
            body,
            WebhookUpdate {
                name: None,
                url: None,
                events: None,
                projects: None,
                enabled: Some(false)
            }
        );
    let label = body.name.as_deref().map(super::valid_name).transpose()?.unwrap_or(&old.name);
    let url = body.url.map(|url| valid_url(app.webhook_targets, organization, &url)).transpose()?;
    let events = body.events.map(names).transpose()?;
    let projects = match body.projects {
        Some(projects) => {
            Some(own_projects(&mut *tx, organization, projects, &old.projects).await?)
        }
        None => None,
    };
    let before = WebhookSettings {
        name: &old.name,
        url: &old.url,
        events: &old.events,
        projects: &old.projects,
        enabled: old.enabled,
    };
    let after = WebhookSettings {
        name: label,
        url: url.as_deref().unwrap_or(&old.url),
        events: events.as_deref().unwrap_or(&old.events),
        projects: projects.as_deref().unwrap_or(&old.projects),
        enabled: body.enabled.unwrap_or(old.enabled),
    };
    tx.update_webhook(id, &after).await?;
    // Also when it is turned on: a change could have added one while it was turned off.
    if !(old.enabled && after.enabled) {
        tx.drop_deliveries(id).await?;
    }
    let mut now = summary(&after);
    // The host can be the same.
    now["url_changed"] = (after.url != old.url).into();
    let entry = AuditEntry {
        organization: Some(organization),
        actor: &principal.name,
        action: if turns_off { "webhook.disable" } else { "webhook.update" },
        target: label,
        before: Some(summary(&before)),
        after: Some(now),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete(
    State(app): State<App>,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<StatusCode> {
    principal.require_permission(Permission::WebhooksManage, None, None)?;
    let organization = &principal.organization;
    let mut tx = app.db.begin().await?;
    limits::lock(&mut *tx, organization, None).await?;
    principal.still_permitted(&mut *tx, Permission::WebhooksManage, None, None).await?;
    let webhook = tx.webhook(organization, id).await?;
    tx.delete_webhook(id).await?;
    let entry = AuditEntry {
        organization: Some(organization),
        actor: &principal.name,
        action: "webhook.delete",
        target: &webhook.name,
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The entry in the audit log makes it count for the limit of a day.
pub async fn test(
    State(app): State<App>,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<StatusCode> {
    principal.require_permission(Permission::WebhooksManage, None, None)?;
    let organization = &principal.organization;
    let mut tx = app.db.begin().await?;
    limits::lock(&mut *tx, organization, None).await?;
    principal.still_permitted(&mut *tx, Permission::WebhooksManage, None, None).await?;
    let webhook = tx.webhook(organization, id).await?;
    if !webhook.enabled {
        return Err(Error::Conflict(Message::WebhookDisabled));
    }
    let entry = AuditEntry {
        organization: Some(organization),
        actor: &principal.name,
        action: webhooks::TEST,
        target: &webhook.name,
        ..Default::default()
    };
    let message = webhooks::send(&mut *tx, id, organization, &entry).await?;
    tx.send_first(id, message).await?;
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    Ok(StatusCode::ACCEPTED)
}
