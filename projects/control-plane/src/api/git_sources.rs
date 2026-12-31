//! Flag files that environments follow. Tokens go in and never come out.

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
use crate::change::{AuditEntry, audit};
use crate::db::{GitSourceRecord, GitSourceSettings, Timestamp, Transaction};
use crate::error::{Error, Result};
use crate::git_source::{FlagProblem, LEASE, Syncer, without_query};
use crate::limits;
use crate::messages::Message;

fn time(seconds: i64) -> Option<Timestamp> {
    (seconds > 0).then(|| Timestamp::from_unix_micros(i128::from(seconds) * 1_000_000))
}

/// The query of the address can hold a secret, so only who may change the source sees it.
fn shown(principal: &Principal, source: GitSourceRecord) -> Value {
    let manages =
        principal.require_permission(Permission::ProjectManage, Some(&source.project), None);
    let url = match manages {
        Ok(()) => source.url.clone(),
        Err(_) => without_query(&source.url),
    };
    let problems: Vec<FlagProblem> =
        serde_json::from_str(&source.flag_problems).unwrap_or_default();
    json!({
        "environment": source.environment,
        "url": url,
        "has_token": !source.token.is_empty(),
        "created_by": source.author,
        "checked_at": time(source.checked_at),
        "applied_at": time(source.applied_at),
        "problem": source.problem,
        "flag_problems": problems,
    })
}

/// Managing the project, and changing flags in the environment.
fn require(principal: &Principal, project: &str, environment: &str) -> Result<()> {
    principal.require_permission(Permission::ProjectManage, Some(project), None)?;
    principal.require_permission(Permission::FlagsWrite, Some(project), Some(environment))
}

/// Under the lock, so that a role that is being taken away cannot be used any more.
async fn still_permitted(
    tx: &mut dyn Transaction,
    principal: &Principal,
    project: &str,
    environment: &str,
) -> Result<()> {
    limits::lock(tx, &principal.organization, Some(project)).await?;
    principal.still_permitted(tx, Permission::ProjectManage, Some(project), None).await?;
    principal.still_permitted(tx, Permission::FlagsWrite, Some(project), Some(environment)).await
}

/// Those of the environments where the caller may change flags.
pub async fn list(
    State(app): State<App>,
    principal: Principal,
    Path(project): Path<String>,
) -> Result<Json<Vec<Value>>> {
    principal.require_view(&project)?;
    let mut sources = app.db.git_sources(&project).await?;
    sources.retain(|s| {
        principal
            .require_permission(Permission::FlagsWrite, Some(&project), Some(&s.environment))
            .is_ok()
    });
    Ok(Json(sources.into_iter().map(|source| shown(&principal, source)).collect()))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewGitSource {
    /// Address of one flag file in the flagd format, such as the raw file of GitHub.
    url: String,
    /// Sent as `Authorization: Bearer`. Left out, the stored one stays, but only for the same
    /// address. Empty removes it.
    token: Option<String>,
}

fn visible(token: &str) -> bool {
    token.len() <= 2000 && token.chars().all(|c| c.is_ascii_graphic())
}

pub async fn save(
    State(app): State<App>,
    principal: Principal,
    Path((project, environment)): Path<(String, String)>,
    Body(body): Body<NewGitSource>,
) -> Result<StatusCode> {
    require(&principal, &project, &environment)?;
    let url = app.webhook_targets.check(&principal.organization, &body.url);
    let url = url.filter(|url| url.fragment().is_none() && url.as_str().len() <= 2000);
    let url = url.ok_or(Error::Invalid(Message::GitSourceUrl))?.to_string();
    if body.token.as_deref().is_some_and(|token| !visible(token)) {
        return Err(Error::Invalid(Message::GitSourceToken));
    }
    let mut tx = app.db.begin().await?;
    still_permitted(&mut *tx, &principal, &project, &environment).await?;
    let environments = tx.environments_of(&project, Some(&environment)).await?;
    let Some(found) = environments.first() else {
        return Err(Error::NotFound(Message::EnvironmentNotFound {
            environment: environment.as_str().into(),
        }));
    };
    if found.needs_approval {
        return Err(Error::Conflict(Message::GitSourceProtected));
    }
    let before = tx.git_source(&project, &environment).await?;
    let token = match (body.token, &before) {
        (Some(token), _) => token,
        (None, Some(before)) if before.url == url => before.token.clone(),
        // Never to another address than the one it was entered for.
        (None, Some(before)) if !before.token.is_empty() => {
            return Err(Error::Invalid(Message::GitSourceTokenAgain));
        }
        (None, _) => String::new(),
    };
    let source = GitSourceSettings {
        id: before.as_ref().map_or_else(Uuid::new_v4, |s| s.id),
        project: &project,
        environment: &environment,
        url: &url,
        token: &token,
        author_id: &principal.id,
        author: &principal.name,
    };
    tx.save_git_source(&source).await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "git_source.save",
        project: Some(&project),
        environment: Some(&environment),
        target: &without_query(&url),
        before: before.as_ref().map(|s| json!({ "url": without_query(&s.url) })),
        after: Some(json!({
            "url": without_query(&url),
            "token_changed": before.as_ref().map_or(!token.is_empty(), |s| s.token != token),
        })),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete(
    State(app): State<App>,
    principal: Principal,
    Path((project, environment)): Path<(String, String)>,
) -> Result<StatusCode> {
    require(&principal, &project, &environment)?;
    let mut tx = app.db.begin().await?;
    still_permitted(&mut *tx, &principal, &project, &environment).await?;
    let before = tx.git_source(&project, &environment).await?;
    if !tx.delete_git_source(&project, &environment).await? {
        return Err(Error::NotFound(Message::ItemNotFound));
    }
    let target = before.map(|s| without_query(&s.url)).unwrap_or_default();
    let entry = AuditEntry {
        actor: &principal.name,
        action: "git_source.delete",
        project: Some(&project),
        environment: Some(&environment),
        target: &target,
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Applies the file again, also when it has not changed. The entry in the audit log makes it
/// count for the limit of a day: each one is a request to an address that anybody can choose.
pub async fn sync(
    State(app): State<App>,
    principal: Principal,
    Path((project, environment)): Path<(String, String)>,
) -> Result<Json<Value>> {
    principal.require_permission(Permission::FlagsWrite, Some(&project), Some(&environment))?;
    let missing = || Error::NotFound(Message::ItemNotFound);
    let mut tx = app.db.begin().await?;
    limits::lock(&mut *tx, &principal.organization, Some(&project)).await?;
    principal
        .still_permitted(&mut *tx, Permission::FlagsWrite, Some(&project), Some(&environment))
        .await?;
    let source = tx.git_source(&project, &environment).await?.ok_or_else(missing)?;
    // Claimed at once, so that no other reader takes it and leaves an unchanged file alone.
    let holder = Uuid::new_v4().to_string();
    let until = app.clock.unix() + LEASE;
    tx.claim_git_source_anew(&project, &environment, &holder, until).await?;
    let entry = AuditEntry {
        actor: &principal.name,
        action: "git_source.sync",
        project: Some(&project),
        environment: Some(&environment),
        target: &without_query(&source.url),
        ..Default::default()
    };
    audit(&mut *tx, entry).await?;
    tx.commit().await?;
    let syncer = Syncer { db: app.db.clone(), clock: app.clock.clone(), files: app.files.clone() };
    syncer.read(&source, &holder, true).await?;
    let sources = app.db.git_sources(&project).await?;
    let source = sources.into_iter().find(|s| s.environment == environment);
    Ok(Json(shown(&principal, source.ok_or_else(missing)?)))
}
