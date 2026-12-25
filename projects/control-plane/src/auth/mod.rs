//! Identities, sessions and permissions.

pub mod github;
pub mod ldap;
pub mod oidc;

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::db::{self, Db, Tx};
use argon2::Argon2;
use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{HeaderMap, Method, header};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use biatec_proto::sha256;
use rand::RngExt;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;
use uuid::Uuid;

use crate::App;
use crate::error::{Error, Result};
use crate::limits::Turn;
use crate::messages::{Message, Part};

pub const SESSION_COOKIE: &str = "biatec_session";
/// Browsers send this header only after a CORS check, which stops other
/// sites from using the session cookie.
pub const CLIENT_HEADER: &str = "x-biatec-client";
/// Names the organization that a page shows, as other tabs of the browser can
/// have chosen another one in the meantime. Without it the choice of the
/// session counts.
pub const ORGANIZATION_HEADER: &str = "x-biatec-organization";
/// The organization of those who run the installation, and the only one of a
/// self-hosted installation.
pub const OPERATOR: &str = "default";
const SESSION_HOURS: i32 = 12;
const MAX_FAILURES: i64 = 10;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Viewer,
    Editor,
    Approver,
    Admin,
}

/// A role in a scope. `None` covers everything in the organization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Grant {
    pub role: Role,
    pub project: Option<String>,
    pub environment: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Principal {
    /// Stable identity, for the four-eyes check.
    pub id: String,
    /// Shown in the audit log.
    pub name: String,
    /// Every request acts in one organization.
    pub organization: String,
    /// Only the ones in this organization.
    pub grants: Vec<Grant>,
    /// Projects of this organization. Others do not exist for the caller.
    #[serde(skip)]
    pub projects: Vec<String>,
    /// Held until the request is answered. The operator has none.
    #[serde(skip)]
    pub turn: Option<Arc<Turn>>,
}

impl Principal {
    fn owns(&self, project: &str) -> bool {
        self.projects.iter().any(|p| p == project)
    }

    /// Whether the caller belongs to those who run the installation, in any role.
    pub fn works_for_operator(&self) -> bool {
        self.organization == OPERATOR && !self.grants.is_empty()
    }

    /// For settings that all organizations share.
    pub fn require_operator(&self) -> Result<()> {
        if self.organization != OPERATOR {
            return Err(Error::Forbidden(Message::OperatorRequired));
        }
        self.require(Role::Admin, None, None)
    }

    /// `None` asks for the permission in every project or environment of the
    /// organization.
    pub fn can(&self, role: Role, project: Option<&str>, environment: Option<&str>) -> bool {
        if project.is_some_and(|p| !self.owns(p)) {
            return false;
        }
        let covers = |scope: &Option<String>, wanted: Option<&str>| match scope {
            None => true,
            Some(scope) => Some(scope.as_str()) == wanted,
        };
        self.grants.iter().any(|g| {
            g.role >= role && covers(&g.project, project) && covers(&g.environment, environment)
        })
    }

    pub fn require(
        &self,
        role: Role,
        project: Option<&str>,
        environment: Option<&str>,
    ) -> Result<()> {
        if self.can(role, project, environment) {
            return Ok(());
        }
        // Do not reveal a project to somebody who has no role in it.
        if let Some(project) = project {
            self.require_view(project)?;
        }
        let role = Part::from(match role {
            Role::Viewer => Message::RoleViewer,
            Role::Editor => Message::RoleEditor,
            Role::Approver => Message::RoleApprover,
            Role::Admin => Message::RoleAdmin,
        });
        Err(Error::Forbidden(match (project, environment) {
            (Some(project), Some(environment)) => Message::EnvironmentRoleRequired {
                role,
                project: project.into(),
                environment: environment.into(),
            },
            (Some(project), None) => Message::ProjectRoleRequired { role, project: project.into() },
            _ => Message::RoleRequired { role },
        }))
    }

    /// The rights were read before the body arrived. Call this with the lock of the
    /// organization before giving somebody access: whoever was removed meanwhile
    /// must not leave a way back.
    pub async fn still_administrator(
        &self,
        tx: &mut Tx,
        project: Option<&str>,
        environment: Option<&str>,
    ) -> Result<()> {
        let still: bool = db::query_scalar("select is_administrator($1, $2, $3, $4)")
            .bind(&self.id)
            .bind(&self.organization)
            .bind(project)
            .bind(environment)
            .fetch_one(tx)
            .await?;
        let role = Part::from(Message::RoleAdmin);
        still.then_some(()).ok_or(Error::Forbidden(Message::RoleRequired { role }))
    }

    /// Reading needs any role that touches the project.
    pub fn require_view(&self, project: &str) -> Result<()> {
        let visible = self.owns(project)
            && self.grants.iter().any(|g| g.project.as_deref().is_none_or(|p| p == project));
        // Do not reveal whether the project exists.
        visible
            .then_some(())
            .ok_or_else(|| Error::NotFound(Message::ProjectNotFound { project: project.into() }))
    }
}

impl FromRequestParts<App> for Principal {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self> {
        let mut principal = authenticate(parts, app).await?;
        let checked = Checked { at: Instant::now(), principal: principal.clone() };
        if principal.works_for_operator() {
            parts.extensions.insert(Unlimited);
        } else {
            // People without an organization do not wait for each other.
            let group = match principal.organization.as_str() {
                OPERATOR => &principal.id,
                organization => organization,
            };
            let turn = Turn::new(app.turns.clone(), group).await?;
            parts.extensions.insert(turn.clone());
            principal.turn = Some(turn);
        }
        checked.again(parts, app).await?;
        parts.extensions.insert(checked);
        Ok(principal)
    }
}

/// The rights of the caller, and when they were read.
#[derive(Clone)]
pub struct Checked {
    at: Instant,
    principal: Principal,
}

impl Checked {
    /// A request can wait for its body and for others. Nobody may use rights that
    /// were taken away meanwhile.
    pub async fn again(&self, parts: &Parts, app: &App) -> Result<()> {
        if self.at.elapsed() < Duration::from_millis(200) {
            return Ok(());
        }
        let now = authenticate(parts, app).await?;
        let (old, same) = (&self.principal, now.organization == self.principal.organization);
        match same && now.id == old.id && now.grants == old.grants {
            true => Ok(()),
            false => Err(Error::Unavailable("the rights changed during the request".into())),
        }
    }
}

/// Lets the caller send large requests. Read by `api::Body`, which comes after
/// the principal in every handler.
#[derive(Clone, Copy)]
pub struct Unlimited;

/// Other websites cannot send this header.
pub fn require_client(headers: &HeaderMap) -> Result<()> {
    let missing = || Error::Forbidden(Message::HeaderMissing { header: CLIENT_HEADER.into() });
    headers.contains_key(CLIENT_HEADER).then_some(()).ok_or_else(missing)
}

async fn authenticate(parts: &Parts, app: &App) -> Result<Principal> {
    if let Some(value) = parts.headers.get(header::AUTHORIZATION) {
        let value = value.to_str().map_err(|_| Error::Unauthorized)?;
        return from_token(&app.db, biatec_proto::auth::strip_scheme(value)).await;
    }
    let session = cookie(&parts.headers, SESSION_COOKIE).ok_or(Error::Unauthorized)?;
    let changes = !matches!(parts.method, Method::GET | Method::HEAD);
    if changes {
        require_client(&parts.headers)?;
    }
    let wanted = match parts.headers.get(ORGANIZATION_HEADER) {
        Some(key) => Some(key.to_str().map_err(|_| Error::NotFound(Message::ItemNotFound))?),
        None => None,
    };
    let principal = from_session(&app.db, session, wanted).await?;
    // Never do in one organization what was meant for another one.
    if wanted.is_some_and(|wanted| wanted != principal.organization) {
        return Err(Error::Conflict(Message::NotInOrganization));
    }
    Ok(principal)
}

type GrantRow = (String, Option<String>, Option<String>);

fn grant((role, project, environment): GrantRow) -> Result<Grant> {
    Ok(Grant { role: serde_json::from_value(role.into())?, project, environment })
}

async fn projects_of(db: &Db, organization: &str) -> Result<Vec<String>> {
    Ok(db::query_scalar("select key from projects where organization = $1")
        .bind(organization)
        .fetch_all(db)
        .await?)
}

async fn from_token(db: &Db, token: &str) -> Result<Principal> {
    type Row = (Uuid, String, String, String, Option<String>, Option<String>);
    let row: Option<Row> = db::query_as(
        "select id, name, organization, role, project, environment from organization_tokens t
         where hash = $1 and (expires_at is null or expires_at > now())
           and not exists (select 1 from organizations where key = t.organization and blocked)",
    )
    .bind(sha256(token))
    .fetch_optional(db)
    .await?;
    let (id, name, organization, role, project, environment) = row.ok_or(Error::Unauthorized)?;
    Ok(Principal {
        id: format!("token:{id}"),
        name: format!("{name} (token)"),
        grants: vec![grant((role, project, environment))?],
        projects: projects_of(db, &organization).await?,
        turn: None,
        organization,
    })
}

async fn from_session(db: &Db, session: &str, wanted: Option<&str>) -> Result<Principal> {
    // The chosen organization counts only as long as the person is a member.
    let row: Option<(Uuid, String, String, Option<String>)> = db::query_as(
        "select u.id, u.username, u.provider, (
             select o from organization_of(u.id) o
             order by o is distinct from coalesce($2, s.organization), o <> 'default', o limit 1)
         from sessions s join users u on u.id = s.user_id
         where s.hash = $1 and s.expires_at > now() and not u.disabled",
    )
    .bind(sha256(session))
    .bind(wanted)
    .fetch_optional(db)
    .await?;
    let (id, username, provider, organization) = row.ok_or(Error::Unauthorized)?;
    // Without any membership there are no grants either.
    let organization = organization.unwrap_or_else(|| OPERATOR.into());
    let grants: Vec<GrantRow> = db::query_as(
        "select b.role, b.project, b.environment from organization_roles b, users u
         where u.id = $1 and b.organization = $2 and (b.user_id = u.id
             -- Directory groups never apply to other accounts or organizations.
             or (b.organization = 'default' and u.provider in ('ldap', 'oidc')
                 and b.group_name = any(u.groups)))
         -- `Checked` compares two answers.
         order by 1, 2, 3",
    )
    .bind(id)
    .bind(&organization)
    .fetch_all(db)
    .await?;
    Ok(Principal {
        id: format!("user:{id}"),
        name: format!("{username} ({provider})"),
        grants: grants.into_iter().map(grant).collect::<Result<_>>()?,
        projects: projects_of(db, &organization).await?,
        turn: None,
        organization,
    })
}

pub fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(name)?.strip_prefix('='))
}

/// A new secret with a prefix that tells its purpose.
pub fn secret(prefix: &str) -> String {
    format!("{prefix}{}", URL_SAFE_NO_PAD.encode(rand::rng().random::<[u8; 32]>()))
}

/// Enough of a secret to recognise it in a list.
pub fn hint(secret: &str) -> String {
    format!("{}…{}", &secret[..8.min(secret.len())], &secret[secret.len().saturating_sub(4)..])
}

pub fn hash_password(password: &str) -> Result<String> {
    if password.chars().count() < 12 {
        return Err(Error::Invalid(Message::PasswordTooShort));
    }
    Argon2::default()
        .hash_password(password.as_bytes(), &SaltString::generate(&mut OsRng))
        .map(|hash| hash.to_string())
        .map_err(|e| Error::Internal(e.to_string()))
}

fn verify_password(password: &str, hash: Option<&str>) -> bool {
    // Verifying a dummy takes the same time, so that response times do not
    // show which users exist.
    const DUMMY: &str = "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHRzb21lc2FsdA$\
        Xk0Yw0Yk0m3hY5Q0b3y8l0mJr8bq3m0m1l2Zz1v9b1s";
    let Ok(parsed) = PasswordHash::new(hash.unwrap_or(DUMMY)) else { return false };
    Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok() && hash.is_some()
}

/// A person confirmed by a directory.
pub struct Identity {
    pub provider: &'static str,
    pub external_id: String,
    pub username: String,
    pub display_name: String,
    pub groups: Vec<String>,
}

/// Checks a password against the directory or the local accounts.
pub async fn login(app: &App, method: &str, username: &str, password: &str) -> Result<Uuid> {
    let username = username.trim().to_lowercase();
    // LDAP treats a bind without password as anonymous and lets it succeed.
    if username.is_empty() || password.is_empty() {
        return Err(Error::InvalidCredentials);
    }
    let failures: i64 = db::query_scalar(
        "select count(*) from login_failures
         where username = $1 and at > now() - interval '15 minutes'",
    )
    .bind(&username)
    .fetch_one(&app.db)
    .await?;
    if failures >= MAX_FAILURES {
        return Err(Error::TooManyAttempts);
    }
    let result = match (method, &app.auth.ldap) {
        ("local", _) => login_local(app, &username, password).await,
        ("ldap", Some(config)) => {
            let identity = tokio::time::timeout(
                Duration::from_secs(15),
                ldap::authenticate(config, &username, password),
            )
            .await
            .map_err(|_| Error::Unavailable("LDAP timeout".into()))??;
            register(&app.db, identity).await
        }
        _ => Err(Error::Invalid(Message::UnknownSignInMethod)),
    };
    if let Err(Error::InvalidCredentials) = result {
        db::query("insert into login_failures (username) values ($1)")
            .bind(&username)
            .execute(&app.db)
            .await?;
    }
    result
}

async fn login_local(app: &App, username: &str, password: &str) -> Result<Uuid> {
    let row: Option<(Uuid, Option<String>)> = db::query_as(
        "select id, password_hash from users
         where provider = 'local' and external_id = $1 and not disabled",
    )
    .bind(username)
    .fetch_optional(&app.db)
    .await?;
    let (id, hash) = row.map_or((None, None), |(id, hash)| (Some(id), hash));
    let password = password.to_owned();
    // Each check needs 19 MiB, and everybody can ask for one.
    static CHECKS: Semaphore = Semaphore::const_new(4);
    let permit = tokio::time::timeout(Duration::from_secs(10), CHECKS.acquire())
        .await
        .map_err(|_| Error::Unavailable("too many sign-ins at once".into()))?
        .map_err(|e| Error::Internal(e.to_string()))?;
    // Hashing is slow on purpose and must not block other requests.
    let check = move || {
        let _permit = permit;
        verify_password(&password, hash.as_deref())
    };
    let valid =
        tokio::task::spawn_blocking(check).await.map_err(|e| Error::Internal(e.to_string()))?;
    id.filter(|_| valid).ok_or(Error::InvalidCredentials)
}

/// Creates or updates the account of a directory user.
pub async fn register(db: &Db, identity: Identity) -> Result<Uuid> {
    let groups: Vec<String> = identity.groups.iter().map(|g| g.to_lowercase()).collect();
    db::query(
        "insert into users (id, provider, external_id, username, display_name, groups)
         values ($1, $2, $3, $4, $5, $6)
         on conflict (provider, external_id) do update
         set username = excluded.username, display_name = excluded.display_name,
             groups = excluded.groups",
    )
    .bind(Uuid::new_v4())
    .bind(identity.provider)
    .bind(&identity.external_id)
    .bind(identity.username)
    .bind(identity.display_name)
    .bind(groups)
    .execute(db)
    .await?;
    let (id, disabled): (Uuid, bool) =
        db::query_as("select id, disabled from users where provider = $1 and external_id = $2")
            .bind(identity.provider)
            .bind(&identity.external_id)
            .fetch_one(db)
            .await?;
    if disabled { Err(Error::InvalidCredentials) } else { Ok(id) }
}

/// Starts a session and returns the `Set-Cookie` value.
pub async fn start_session(app: &App, user: Uuid) -> Result<String> {
    let session = secret("");
    let mut tx = app.db.begin().await?;
    db::query(
        "insert into sessions (hash, user_id, expires_at, organization)
         select $1, id, now() + make_interval(hours => $3), last_organization
         from users where id = $2",
    )
    .bind(sha256(&session))
    .bind(user)
    .bind(SESSION_HOURS)
    .execute(&mut tx)
    .await?;
    db::query("update users set last_login_at = now() where id = $1")
        .bind(user)
        .execute(&mut tx)
        .await?;
    let name: String =
        db::query_scalar("select username || ' (' || provider || ')' from users where id = $1")
            .bind(user)
            .fetch_one(&mut tx)
            .await?;
    // The log of the operator is kept for good, so it does not hold the people
    // of the public service.
    let recorded: bool = db::query_scalar(
        "select provider <> 'github' or $2 in (select organization_of(id))
             from users where id = $1",
    )
    .bind(user)
    .bind(OPERATOR)
    .fetch_one(&mut tx)
    .await?;
    if recorded {
        let entry = crate::change::AuditEntry {
            actor: &name,
            action: "auth.login",
            target: &name,
            ..Default::default()
        };
        crate::change::audit(&mut tx, entry).await?;
    }
    tx.commit().await?;
    Ok(set_cookie(app, SESSION_COOKIE, &session, SESSION_HOURS * 3600, "Strict"))
}

/// One sign-in with a provider. The browser keeps the secret in a cookie, and
/// everything else follows from it: whoever only starts sign-ins stores nothing.
pub struct Flow {
    provider: &'static str,
    pub secret: String,
}

impl Flow {
    pub fn new(provider: &'static str) -> Self {
        Self { provider, secret: secret("") }
    }

    /// The flow of this browser, if the answer belongs to it.
    pub fn resume(provider: &'static str, secret: &str, state: &str) -> Result<Self> {
        let flow = Self { provider, secret: secret.to_owned() };
        (flow.state() == state).then_some(flow).ok_or(Error::InvalidCredentials)
    }

    fn part(&self, purpose: &str) -> String {
        URL_SAFE_NO_PAD.encode(sha256(format!("{} {purpose} {}", self.provider, self.secret)))
    }

    pub fn state(&self) -> String {
        self.part("state")
    }

    pub fn verifier(&self) -> String {
        self.part("verifier")
    }

    pub fn nonce(&self) -> String {
        self.part("nonce")
    }

    pub fn challenge(&self) -> String {
        URL_SAFE_NO_PAD.encode(sha256(self.verifier()))
    }

    /// Call this after the provider has accepted the code. Each flow works once.
    pub async fn finish(&self, db: &Db) -> Result<()> {
        let first = db::query(
            "insert into oidc_flows (state_hash, verifier, nonce, expires_at)
             values ($1, '', '', now() + interval '1 day') on conflict do nothing",
        )
        .bind(sha256(self.state()))
        .execute(db)
        .await?;
        (first == 1).then_some(()).ok_or(Error::InvalidCredentials)
    }
}

pub fn set_cookie(app: &App, name: &str, value: &str, seconds: i32, same_site: &str) -> String {
    let secure = if app.auth.cookie_secure { "; Secure" } else { "" };
    format!("{name}={value}; Path=/api; HttpOnly; SameSite={same_site}; Max-Age={seconds}{secure}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn principal(role: Role, project: Option<&str>, environment: Option<&str>) -> Principal {
        let grant = Grant {
            role,
            project: project.map(Into::into),
            environment: environment.map(Into::into),
        };
        Principal {
            id: String::new(),
            name: String::new(),
            organization: "acme".into(),
            grants: vec![grant],
            projects: vec!["a".into(), "b".into()],
            turn: None,
        }
    }

    #[test]
    fn scopes() {
        let admin = principal(Role::Admin, None, None);
        assert!(
            admin.can(Role::Viewer, Some("a"), Some("prod")) && admin.can(Role::Admin, None, None)
        );
        let scoped = principal(Role::Editor, Some("a"), Some("dev"));
        assert!(scoped.can(Role::Editor, Some("a"), Some("dev")));
        for (role, project, environment) in [
            (Role::Approver, Some("a"), Some("dev")),
            (Role::Editor, Some("b"), Some("dev")),
            (Role::Editor, Some("a"), Some("prod")),
            // A partial scope must not count as the whole.
            (Role::Editor, Some("a"), None),
            (Role::Editor, None, Some("dev")),
            (Role::Editor, None, None),
        ] {
            assert!(
                !scoped.can(role, project, environment),
                "{role:?} {project:?} {environment:?}"
            );
        }
        assert!(scoped.require_view("a").is_ok() && scoped.require_view("b").is_err());
        // The project of another organization, for an administrator.
        assert!(!admin.can(Role::Viewer, Some("c"), None) && admin.require_view("c").is_err());
        assert!(admin.require_operator().is_err());
    }

    #[test]
    fn passwords() {
        let hash = hash_password("correct horse battery").unwrap();
        assert!(verify_password("correct horse battery", Some(&hash)));
        assert!(!verify_password("wrong horse battery", Some(&hash)));
        assert!(!verify_password("anything", None));
        assert!(hash_password("short").is_err());
    }

    #[test]
    fn cookies() {
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, "a=1; biatec_session=xyz; b=2".parse().unwrap());
        assert_eq!(cookie(&headers, SESSION_COOKIE), Some("xyz"));
        assert_eq!(cookie(&headers, "session"), None);
    }
}
