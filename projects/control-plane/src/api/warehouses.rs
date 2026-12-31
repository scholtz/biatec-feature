//! The data warehouses of an organization, for its administrators. Secrets go in and never
//! come out.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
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
use crate::warehouse::KINDS;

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
            "problem": w.problem,
        })
    });
    Ok(Json(shown.collect()))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewWarehouse {
    /// Address of the HTTP interface, such as `https://example.com:8443`.
    url: String,
    database: String,
    username: String,
    /// Can be left out when nothing else changes it: the stored one stays.
    #[serde(default)]
    password: Option<String>,
}

fn invalid(field: &str) -> Error {
    Error::Invalid(Message::WarehouseField { field: field.into() })
}

fn destination(settings: &str) -> Value {
    serde_json::from_str(settings).unwrap_or(Value::Null)
}

fn same_account(settings: &str, url: &str, username: &str) -> bool {
    serde_json::from_str::<Value>(settings)
        .is_ok_and(|old| old["url"] == url && old["username"] == username)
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
    let name = |text: &str| {
        !text.is_empty()
            && text.len() <= 100
            && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    };
    let url = app.webhook_targets.check(organization, &body.url).ok_or_else(|| invalid("url"))?;
    // Credentials belong into their fields, not into the address.
    if url.query().is_some() || url.fragment().is_some() {
        return Err(invalid("url"));
    }
    if !name(&body.database) {
        return Err(invalid("database"));
    }
    if !name(&body.username) {
        return Err(invalid("username"));
    }
    let settings = json!({ "url": url.as_str(), "database": body.database,
        "username": body.username })
    .to_string();
    // Under the lock, so that a role that is being taken away cannot save, and two changes
    // follow each other.
    let mut tx = app.db.begin().await?;
    limits::lock(&mut *tx, organization, None).await?;
    principal.still_permitted(&mut *tx, Permission::OrganizationManage, None, None).await?;
    let before = stored(&app, organization, &kind).await?;
    let secret = match (body.password, &before) {
        (Some(password), _)
            if password.len() <= 1000 && !password.chars().any(char::is_control) =>
        {
            password
        }
        // Never to another address or user than the one it was entered for.
        (None, Some(before)) if same_account(&before.settings, url.as_str(), &body.username) => {
            before.secret.clone()
        }
        _ => return Err(invalid("password")),
    };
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
            after["password_changed"] = before.as_ref().is_none_or(|w| w.secret != secret).into();
            after
        }),
        ..Default::default()
    };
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
        Error::Conflict(Message::WarehouseFailed { problem: error.to_string().into() })
    };
    app.warehouses.open(&warehouse).map_err(failed)?.check().await.map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}
