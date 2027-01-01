//! The data warehouses of an organization, for its administrators. Secrets go in and never
//! come out.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use jsonwebtoken::EncodingKey;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::Body;
use crate::App;
use crate::auth::{Permission, Principal};
use crate::billing;
use crate::change::{AuditEntry, audit};
use crate::db::{WarehouseRecord, WarehouseSettings};
use crate::error::{Error, Result};
use crate::limits;
use crate::messages::Message;
use crate::warehouse::{KINDS, message_of};

fn known(kind: &str) -> Result<()> {
    match KINDS.contains(&kind) {
        true => Ok(()),
        false => Err(Error::NotFound(Message::ItemNotFound)),
    }
}

async fn stored(app: &App, organization: &str, kind: &str) -> Result<Option<WarehouseRecord>> {
    let all = app.db.warehouses().await?;
    Ok(all.into_iter().find(|w| w.organization == organization && w.kind == kind))
}

pub async fn list(State(app): State<App>, principal: Principal) -> Result<Json<Vec<Value>>> {
    principal.require_permission(Permission::OrganizationManage, None, None)?;
    let all = app.db.warehouses().await?;
    let own = all.into_iter().filter(|w| w.organization == principal.organization);
    let shown = own.map(|w| {
        json!({
            "kind": w.kind,
            "settings": serde_json::from_str::<Value>(&w.settings).unwrap_or(Value::Null),
            "exported_through": w.exported_through,
            "problem": match message_of(&w.problem) {
                Some(message) => message.localized(),
                None => w.problem,
            },
        })
    });
    Ok(Json(shown.collect()))
}

/// For ClickHouse `url`, `database`, `username` and `password`. For BigQuery `dataset`, `key`
/// and `project`.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewWarehouse {
    /// Address of the HTTP interface, such as `https://example.com:8443`.
    url: Option<String>,
    database: Option<String>,
    username: Option<String>,
    /// Can be left out when the address and the user stay: the stored one stays.
    password: Option<String>,
    /// The Google Cloud project. Left out, the one that the key file names.
    project: Option<String>,
    dataset: Option<String>,
    /// The JSON key file of a service account. Can be left out: the stored key stays.
    key: Option<String>,
}

fn invalid(field: &str) -> Error {
    Error::Invalid(Message::WarehouseField { field: field.into() })
}

/// Letters, digits and `_`, and what `more` names.
fn named<'a>(text: Option<&'a str>, more: &str, field: &str) -> Result<&'a str> {
    text.filter(|text| {
        !text.is_empty()
            && text.len() <= 100
            && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || more.contains(c))
    })
    .ok_or_else(|| invalid(field))
}

fn destination(settings: &str) -> Value {
    serde_json::from_str(settings).unwrap_or(Value::Null)
}

/// The first of the fields that is given although it belongs to another kind.
fn foreign(fields: &[(&str, &Option<String>)]) -> Result<()> {
    match fields.iter().find(|(_, value)| value.is_some()) {
        Some((name, _)) => Err(invalid(name)),
        None => Ok(()),
    }
}

/// The settings without secrets, and the secret.
fn clickhouse(
    app: &App,
    organization: &str,
    body: &NewWarehouse,
    before: Option<&WarehouseRecord>,
) -> Result<(Value, String)> {
    foreign(&[("project", &body.project), ("dataset", &body.dataset), ("key", &body.key)])?;
    let url = body.url.as_deref().and_then(|url| app.webhook_targets.check(organization, url));
    let url = url.ok_or_else(|| invalid("url"))?;
    // Credentials belong into their fields, not into the address.
    if url.query().is_some() || url.fragment().is_some() {
        return Err(invalid("url"));
    }
    let database = named(body.database.as_deref(), "-", "database")?;
    let username = named(body.username.as_deref(), "-", "username")?;
    let secret = match (&body.password, before) {
        (Some(password), _)
            if password.len() <= 1000 && !password.chars().any(char::is_control) =>
        {
            password.clone()
        }
        // Never to another address or user than the one it was entered for.
        (None, Some(before))
            if destination(&before.settings)["url"] == url.as_str()
                && destination(&before.settings)["username"] == username =>
        {
            before.secret.clone()
        }
        _ => return Err(invalid("password")),
    };
    let settings = json!({ "url": url.as_str(), "database": database, "username": username });
    Ok((settings, secret))
}

/// What is used of the key file of a service account. The addresses that it names are not.
#[derive(Deserialize)]
struct KeyFile {
    client_email: String,
    private_key: String,
    project_id: Option<String>,
}

fn bigquery(body: &NewWarehouse, before: Option<&WarehouseRecord>) -> Result<(Value, String)> {
    foreign(&[
        ("url", &body.url),
        ("database", &body.database),
        ("username", &body.username),
        ("password", &body.password),
    ])?;
    let file = match body.key.as_deref() {
        Some(text) if text.len() <= 10_000 => {
            Some(serde_json::from_str::<KeyFile>(text).map_err(|_| invalid("key"))?)
        }
        Some(_) => return Err(invalid("key")),
        None => None,
    };
    let (email, secret, project, key_project) = match (file, before) {
        (Some(file), _) => {
            (file.client_email, file.private_key, file.project_id.clone(), file.project_id)
        }
        // It is only ever sent to Google, so it may serve another project or dataset.
        (None, Some(before)) => {
            let settings = destination(&before.settings);
            let email = settings["client_email"].as_str().unwrap_or_default().to_owned();
            let project = settings["project"].as_str().map(str::to_owned);
            let key_project = settings["key_project"].as_str().map(str::to_owned);
            (email, before.secret.clone(), project, key_project)
        }
        (None, None) => return Err(invalid("key")),
    };
    if email.len() > 200 || !email.contains('@') || email.chars().any(char::is_control) {
        return Err(invalid("key"));
    }
    if EncodingKey::from_rsa_pem(secret.as_bytes()).is_err() {
        return Err(invalid("key"));
    }
    let project = body.project.as_deref().or(project.as_deref());
    let project = named(project, "-.:", "project")?;
    // Nothing that a path takes for a step.
    if !project.starts_with(|c: char| c.is_ascii_alphanumeric()) {
        return Err(invalid("project"));
    }
    let dataset = named(body.dataset.as_deref(), "", "dataset")?;
    // The project of the key tells a form whether the other one was chosen by somebody.
    let settings = json!({ "project": project, "dataset": dataset, "client_email": email,
        "key_project": key_project });
    Ok((settings, secret))
}

pub async fn save(
    State(app): State<App>,
    principal: Principal,
    Path(kind): Path<String>,
    Body(body): Body<NewWarehouse>,
) -> Result<StatusCode> {
    principal.require_permission(Permission::OrganizationManage, None, None)?;
    known(&kind)?;
    let organization = principal.organization.as_str();
    // Under the lock, so that a role that is being taken away cannot save, and two changes
    // follow each other.
    let mut tx = app.db.begin().await?;
    limits::lock(&mut *tx, organization, None).await?;
    principal.still_permitted(&mut *tx, Permission::OrganizationManage, None, None).await?;
    let before = stored(&app, organization, &kind).await?;
    let (settings, secret) = match kind.as_str() {
        "bigquery" => bigquery(&body, before.as_ref())?,
        _ => clickhouse(&app, organization, &body, before.as_ref())?,
    };
    let settings = settings.to_string();
    // A new one starts with the last day that is over.
    let yesterday = billing::today(&*app.clock).saturating_sub(time::Duration::days(1));
    let first_day = billing::day(yesterday);
    let entry = AuditEntry {
        organization: Some(organization),
        actor: &principal.name,
        action: "warehouse.save",
        target: &kind,
        // Where the data goes, so that a change of it can be seen. Never the password.
        before: before.as_ref().map(|w| destination(&w.settings)),
        after: Some({
            let mut after = destination(&settings);
            after["secret_changed"] = before.as_ref().is_none_or(|w| w.secret != secret).into();
            after
        }),
        ..Default::default()
    };
    // Another place has nothing yet: it starts as a new one does. But not while days still
    // wait, as after failures, which a correction must not lose.
    let last = billing::day(billing::today(&*app.clock).saturating_sub(time::Duration::days(1)));
    let moved = before.as_ref().is_some_and(|w| {
        if w.exported_through < last {
            return false;
        }
        let (old, new) = (destination(&w.settings), destination(&settings));
        ["url", "database", "project", "dataset"].iter().any(|name| old[*name] != new[*name])
    });
    if moved {
        tx.delete_warehouse(organization, &kind).await?;
    }
    let before = before.filter(|_| !moved);
    let warehouse = WarehouseSettings {
        id: before.map_or_else(Uuid::new_v4, |w| w.id),
        organization,
        kind: &kind,
        settings: &settings,
        secret: &secret,
        first_day: &first_day,
    };
    tx.save_warehouse(&warehouse).await?;
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete(
    State(app): State<App>,
    principal: Principal,
    Path(kind): Path<String>,
) -> Result<StatusCode> {
    principal.require_permission(Permission::OrganizationManage, None, None)?;
    known(&kind)?;
    let organization = principal.organization.as_str();
    let mut tx = app.db.begin().await?;
    limits::lock(&mut *tx, organization, None).await?;
    principal.still_permitted(&mut *tx, Permission::OrganizationManage, None, None).await?;
    let before = stored(&app, organization, &kind).await?;
    if !tx.delete_warehouse(organization, &kind).await? {
        return Err(Error::NotFound(Message::ItemNotFound));
    }
    let entry = AuditEntry {
        organization: Some(organization),
        actor: &principal.name,
        action: "warehouse.delete",
        target: &kind,
        before: before.map(|w| destination(&w.settings)),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Signs in and looks for the tables. The entry in the audit log makes it count for the limit
/// of a day: each test is a request to an address that anybody can choose.
pub async fn test(
    State(app): State<App>,
    principal: Principal,
    Path(kind): Path<String>,
) -> Result<StatusCode> {
    principal.require_permission(Permission::OrganizationManage, None, None)?;
    known(&kind)?;
    let warehouse = stored(&app, &principal.organization, &kind)
        .await?
        .ok_or(Error::NotFound(Message::ItemNotFound))?;
    let organization = principal.organization.as_str();
    let mut tx = app.db.begin().await?;
    limits::lock(&mut *tx, organization, None).await?;
    principal.still_permitted(&mut *tx, Permission::OrganizationManage, None, None).await?;
    let entry = AuditEntry {
        organization: Some(organization),
        actor: &principal.name,
        action: "warehouse.test",
        target: &kind,
        after: Some(destination(&warehouse.settings)),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    let failed = |error: crate::warehouse::WarehouseError| {
        Error::Conflict(Message::WarehouseFailed { problem: error.message().into() })
    };
    app.warehouses.open(&warehouse).map_err(failed)?.check().await.map_err(failed)?;
    // What failed before is tried again in the next round.
    app.db.resume_warehouse(warehouse.id).await?;
    Ok(StatusCode::NO_CONTENT)
}
