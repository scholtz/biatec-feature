//! Identities, sessions and permissions.

pub mod directory;
pub mod github;
pub mod ldap;
pub mod oidc;
pub mod permissions;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use argon2::Argon2;
use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use async_trait::async_trait;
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
use tokio::time::Instant;
use uuid::Uuid;

use self::directory::Directory;
pub use self::permissions::{Permission, Permissions};
use crate::App;
use crate::change::{AuditEntry, audit};
use crate::db::{
    Access, Accounts, CustomRoleRecord, GrantRecord, NewIdentity, NewSession, TokenHolder,
};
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
pub(crate) const MAX_FAILURES: i64 = 10;
pub(crate) const FAILURE_MINUTES: i32 = 15;
/// Characters. Longer than an email address or the name of a directory entry, and short
/// enough for the index of every database.
pub const LONGEST_NAME: usize = 400;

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
    /// Those of the role, or fewer for a token that was made with fewer.
    pub permissions: Permissions,
    pub project: Option<String>,
    pub environment: Option<String>,
}

impl Grant {
    pub fn new(role: Role, project: Option<String>, environment: Option<String>) -> Self {
        Self { role, permissions: role.permissions(), project, environment }
    }

    /// Whether the scope of this one includes the project and the environment. `None` asks
    /// for all of them.
    fn covers(&self, project: Option<&str>, environment: Option<&str>) -> bool {
        let covers = |scope: &Option<String>, wanted: Option<&str>| match scope {
            None => true,
            Some(scope) => Some(scope.as_str()) == wanted,
        };
        covers(&self.project, project) && covers(&self.environment, environment)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Principal {
    /// Stable identity.
    pub id: String,
    /// The identity of the person who acts, also with a token: for the four-eyes check.
    /// `None` for a token of a version that did not store who created it.
    #[serde(skip)]
    pub person: Option<String>,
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
        // Each permission may come from another role, and some role has to be here.
        let here = || self.grants.iter().filter(|g| g.covers(project, environment));
        here().next().is_some()
            && role.permissions().iter().all(|p| here().any(|g| g.permissions.contains(p)))
    }

    /// Like `can`, for a permission. A token that was made with fewer permissions than its role
    /// has only these.
    pub fn permits(
        &self,
        permission: Permission,
        project: Option<&str>,
        environment: Option<&str>,
    ) -> bool {
        if project.is_some_and(|p| !self.owns(p)) {
            return false;
        }
        let given =
            |g: &&Grant| g.permissions.contains(permission) && g.covers(project, environment);
        self.grants.iter().any(|g| given(&g))
    }

    /// Whether the permission is given in some project or environment, for those who may see only
    /// what is within their reach.
    pub fn permits_somewhere(&self, permission: Permission) -> bool {
        self.grants.iter().any(|g| g.permissions.contains(permission))
    }

    /// Every one of the permissions here, so that nobody gives more than they have.
    pub fn holds(
        &self,
        wanted: Permissions,
        project: Option<&str>,
        environment: Option<&str>,
    ) -> bool {
        wanted.iter().all(|p| self.permits(p, project, environment))
    }

    /// For lists that show only what is within the reach of the caller.
    pub fn require_somewhere(&self, permission: Permission) -> Result<()> {
        match self.permits_somewhere(permission) {
            true => Ok(()),
            false => Err(self.refuse(permission.smallest_role(), None, None)),
        }
    }

    pub fn require_permission(
        &self,
        permission: Permission,
        project: Option<&str>,
        environment: Option<&str>,
    ) -> Result<()> {
        match self.permits(permission, project, environment) {
            true => Ok(()),
            false => Err(self.refuse(permission.smallest_role(), project, environment)),
        }
    }

    /// The caller may not give permissions that they do not have in the scope.
    pub fn require_to_give(
        &self,
        wanted: Permissions,
        project: Option<&str>,
        environment: Option<&str>,
    ) -> Result<()> {
        match self.holds(wanted, project, environment) {
            true => Ok(()),
            false => Err(self.refuse(wanted.smallest_role(), project, environment)),
        }
    }

    pub fn require(
        &self,
        role: Role,
        project: Option<&str>,
        environment: Option<&str>,
    ) -> Result<()> {
        match self.can(role, project, environment) {
            true => Ok(()),
            false => Err(self.refuse(role, project, environment)),
        }
    }

    fn refuse(&self, role: Role, project: Option<&str>, environment: Option<&str>) -> Error {
        // Do not reveal a project to somebody who has no role in it.
        if let Some(Err(error)) = project.map(|project| self.require_view(project)) {
            return error;
        }
        let role = Part::from(match role {
            Role::Viewer => Message::RoleViewer,
            Role::Editor => Message::RoleEditor,
            Role::Approver => Message::RoleApprover,
            Role::Admin => Message::RoleAdmin,
        });
        Error::Forbidden(match (project, environment) {
            (Some(project), Some(environment)) => Message::EnvironmentRoleRequired {
                role,
                project: project.into(),
                environment: environment.into(),
            },
            (Some(project), None) => Message::ProjectRoleRequired { role, project: project.into() },
            _ => Message::RoleRequired { role },
        })
    }

    /// The rights were read before the body arrived. Call this with the lock of the
    /// organization before giving somebody access: whoever was removed meanwhile
    /// must not leave a way back. A token counts with its owner, and must still exist.
    pub async fn still_permitted(
        &self,
        tx: &mut dyn Access,
        wanted: impl Into<Permissions>,
        project: Option<&str>,
        environment: Option<&str>,
    ) -> Result<()> {
        let wanted = wanted.into();
        let Some(token) = self.id.strip_prefix("token:") else {
            return self.still_holds(tx, wanted, project, environment).await;
        };
        let token = token.parse::<Uuid>().map_err(|_| Error::Unauthorized)?;
        // Revoked meanwhile?
        match tx.token(&self.organization, token).await {
            Err(crate::db::Error::NotFound) => return Err(Error::Unauthorized),
            other => other.map(|_| ())?,
        }
        match self.person {
            Some(_) => self.still_holds(tx, wanted, project, environment).await,
            // Of a version that did not store the person: what the token says.
            None => {
                let still =
                    tx.is_administrator(&self.id, &self.organization, project, environment).await?;
                let role = Part::from(Message::RoleAdmin);
                still.then_some(()).ok_or(Error::Forbidden(Message::RoleRequired { role }))
            }
        }
    }

    /// For a change that the caller was allowed when the request arrived: they may have lost
    /// the role since. Call it in the transaction of the change.
    pub async fn recheck(
        &self,
        tx: &mut dyn Access,
        role: Role,
        project: Option<&str>,
        environment: Option<&str>,
    ) -> Result<()> {
        // Without a lock of the token, which would let every write with it wait for the one
        // before, and a change of environments for those of their projects.
        if let Some(token) = self.id.strip_prefix("token:") {
            let token = token.parse::<Uuid>().map_err(|_| Error::Unauthorized)?;
            if !tx.token_is_live(&self.organization, token).await? {
                return Err(Error::Unauthorized);
            }
            // Of a version that did not store the person: what the token says.
            if self.person.is_none() {
                return Ok(());
            }
        }
        self.still_holds(tx, role.permissions(), project, environment).await
    }

    /// The person still has the role in the scope. Call this with the lock of the
    /// organization before something outlasts their rights, like a token. The lock keeps others
    /// from changing roles, so what is committed is what counts.
    pub async fn still_holds(
        &self,
        tx: &mut dyn Access,
        wanted: Permissions,
        project: Option<&str>,
        environment: Option<&str>,
    ) -> Result<()> {
        let person = self.person.as_deref().and_then(|p| p.strip_prefix("user:"));
        let person = person.and_then(|p| p.parse::<Uuid>().ok()).ok_or(Error::Unauthorized)?;
        let held = tx.active_grants(person, &self.organization).await?;
        let custom = match uses_custom(&held) {
            true => tx.defined_roles(&self.organization).await?,
            false => vec![],
        };
        let held: Vec<Grant> =
            held.into_iter().map(|g| Grant::resolve(g, &custom)).collect::<Result<_>>()?;
        // Each permission may come from another role, as when the caller was checked.
        // And at least a role here, also when nothing special is wanted.
        let holds = held.iter().any(|g| g.covers(project, environment))
            && wanted.iter().all(|p| {
                held.iter().any(|g| g.permissions.contains(p) && g.covers(project, environment))
            });
        let shown = Part::from(match wanted.smallest_role() {
            Role::Viewer => Message::RoleViewer,
            Role::Editor => Message::RoleEditor,
            Role::Approver => Message::RoleApprover,
            Role::Admin => Message::RoleAdmin,
        });
        holds.then_some(()).ok_or(Error::Forbidden(Message::RoleRequired { role: shown }))
    }

    /// The environments of the project that the caller may read, `None` for all of them.
    pub fn environments_of(&self, project: &str) -> Option<Vec<&str>> {
        let here = self.grants.iter().filter(|g| g.project.as_deref().is_none_or(|p| p == project));
        here.map(|grant| grant.environment.as_deref()).collect()
    }

    /// Whether the caller may read what belongs to this environment of the project.
    pub fn sees(&self, project: &str, environment: &str) -> bool {
        self.environments_of(project).is_none_or(|reach| reach.contains(&environment))
    }

    /// Reading needs any role that touches the project. What belongs to one environment
    /// needs a role there, see `sees`.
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
        return from_token(&*app.db, biatec_proto::auth::strip_scheme(value)).await;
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
    let principal = from_session(&*app.db, session, wanted).await?;
    // Never do in one organization what was meant for another one.
    if wanted.is_some_and(|wanted| wanted != principal.organization) {
        return Err(Error::Conflict(Message::NotInOrganization));
    }
    Ok(principal)
}

/// The role of an assignment that a custom role gives.
pub fn custom_role_key(name: &str) -> String {
    format!("c:{name}")
}

/// The permissions in a stored list. A name that this version does not know gives nothing: a
/// newer one may have written it.
pub fn permissions_of(list: serde_json::Value) -> Result<Permissions> {
    // Something else than a list gives nothing, too.
    let names: Vec<serde_json::Value> = serde_json::from_value(list).unwrap_or_default();
    let list: Vec<Permission> =
        names.into_iter().filter_map(|name| serde_json::from_value(name).ok()).collect();
    Ok(Permissions::of(&list))
}

/// Whether the definitions are needed: most organizations have none, and ask nothing for them.
fn uses_custom(held: &[GrantRecord]) -> bool {
    held.iter().any(|g| g.role.starts_with("c:"))
}

impl Grant {
    /// A role of the program, or one that the organization has defined. Those have no more
    /// than their permissions, and the smallest role stands for them where roles are compared.
    pub fn resolve(record: GrantRecord, custom: &[CustomRoleRecord]) -> Result<Self> {
        let Some(name) = record.role.strip_prefix("c:") else {
            return Self::try_from(record);
        };
        let defined = custom.iter().find(|role| role.name == name);
        let permissions = match defined {
            Some(role) => permissions_of(role.permissions.clone())?,
            None => Permissions::of(&[]),
        };
        Ok(Self {
            role: Role::Viewer,
            permissions,
            project: record.project,
            environment: record.environment,
        })
    }
}

impl TryFrom<GrantRecord> for Grant {
    type Error = Error;

    fn try_from(grant: GrantRecord) -> Result<Self> {
        let GrantRecord { role, project, environment } = grant;
        let role: Role = serde_json::from_value(role.into())?;
        Ok(Self::new(role, project, environment))
    }
}

/// What a token may do while its owner has rights: never more than the owner, so a token
/// ends with the membership and gets smaller when the owner loses a role. Each right of the
/// owner that overlaps the scope of the token gives one, the smaller role in the smaller scope.
pub fn limited_to(token: &Grant, owner: &[Grant]) -> Vec<Grant> {
    let narrower = |a: &Option<String>, b: &Option<String>| match (a, b) {
        (None, other) | (other, None) => Some(other.clone()),
        (Some(a), Some(b)) if a == b => Some(Some(a.clone())),
        _ => None,
    };
    let limited: Vec<Grant> = owner
        .iter()
        .filter_map(|g| {
            Some(Grant {
                role: g.role.min(token.role),
                permissions: g.permissions.intersect(token.permissions),
                project: narrower(&token.project, &g.project)?,
                environment: narrower(&token.environment, &g.environment)?,
            })
        })
        .collect();
    limited
}

async fn from_token(accounts: &dyn Accounts, token: &str) -> Result<Principal> {
    let token = accounts.token(&sha256(token)).await?.ok_or(Error::Unauthorized)?;
    of_token(accounts, token).await
}

/// What the token may do now.
async fn of_token(accounts: &dyn Accounts, token: TokenHolder) -> Result<Principal> {
    let mut own: Grant = token.grant.try_into()?;
    if let Some(list) = token.permissions {
        // A name that this version does not know gives nothing: a newer one may have written it.
        // The role that is stored has no more, for versions that do not know the list.
        own.permissions = permissions_of(list)?;
    }
    let grants = match token.owner.as_deref() {
        // Of a version that did not store the person.
        None => vec![own],
        Some(owner) => {
            let person = owner.strip_prefix("user:").and_then(|id| id.parse::<Uuid>().ok());
            let person = person.ok_or(Error::Unauthorized)?;
            if !accounts.person_active(person).await? {
                return Err(Error::Unauthorized);
            }
            let held = accounts.grants(person, &token.organization).await?;
            let custom = match uses_custom(&held) {
                true => accounts.custom_roles(&token.organization).await?,
                false => vec![],
            };
            let held: Vec<Grant> =
                held.into_iter().map(|g| Grant::resolve(g, &custom)).collect::<Result<_>>()?;
            let limited = limited_to(&own, &held);
            if limited.is_empty() {
                return Err(Error::Unauthorized);
            }
            limited
        }
    };
    Ok(Principal {
        id: format!("token:{}", token.id),
        person: token.owner,
        name: format!("{} (token)", token.name),
        grants,
        projects: accounts.projects_of(&token.organization).await?,
        turn: None,
        organization: token.organization,
    })
}

/// What whoever scheduled something may do now: the caller that `author_id` would be, if they
/// called. `Unauthorized` when they could not call at all any more.
pub async fn author(
    accounts: &dyn Accounts,
    organization: &str,
    author_id: &str,
) -> Result<Principal> {
    if let Some(token) = author_id.strip_prefix("token:") {
        let token = token.parse::<Uuid>().map_err(|_| Error::Unauthorized)?;
        let token = accounts.token_by_id(token).await?.ok_or(Error::Unauthorized)?;
        return of_token(accounts, token).await;
    }
    let person = author_id.strip_prefix("user:").and_then(|id| id.parse::<Uuid>().ok());
    let person = person.ok_or(Error::Unauthorized)?;
    if !accounts.person_active(person).await? {
        return Err(Error::Unauthorized);
    }
    let held = accounts.grants(person, organization).await?;
    let custom = match uses_custom(&held) {
        true => accounts.custom_roles(organization).await?,
        false => vec![],
    };
    Ok(Principal {
        id: author_id.to_owned(),
        person: Some(author_id.to_owned()),
        name: String::new(),
        grants: held.into_iter().map(|g| Grant::resolve(g, &custom)).collect::<Result<_>>()?,
        projects: accounts.projects_of(organization).await?,
        turn: None,
        organization: organization.to_owned(),
    })
}

async fn from_session(
    accounts: &dyn Accounts,
    session: &str,
    wanted: Option<&str>,
) -> Result<Principal> {
    let person = accounts.session(&sha256(session), wanted).await?.ok_or(Error::Unauthorized)?;
    // Without any membership there are no grants either.
    let organization = person.organization.unwrap_or_else(|| OPERATOR.into());
    let grants = accounts.grants(person.id, &organization).await?;
    let custom = match uses_custom(&grants) {
        true => accounts.custom_roles(&organization).await?,
        false => vec![],
    };
    let id = format!("user:{}", person.id);
    Ok(Principal {
        person: Some(id.clone()),
        id,
        name: format!("{} ({})", person.username, person.provider),
        grants: grants.into_iter().map(|g| Grant::resolve(g, &custom)).collect::<Result<_>>()?,
        projects: accounts.projects_of(&organization).await?,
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

/// Where people sign in, besides the local accounts. Only `main` chooses what is behind it.
#[derive(Clone, Default)]
pub struct Providers {
    pub directory: Option<Arc<dyn Directory>>,
    pub oidc: Option<Arc<dyn Provider>>,
    pub github: Option<Arc<dyn Provider>>,
}

/// Signs people in on its own page.
#[async_trait]
pub trait Provider: Send + Sync {
    /// Address for the browser.
    async fn start(&self, flow: &Flow) -> Result<String>;

    /// Exchanges the code that the browser came back with.
    async fn finish(&self, flow: &Flow, code: &str) -> Result<Identity>;
}

/// A person confirmed by a provider.
#[derive(Debug, Clone, PartialEq)]
pub struct Identity {
    pub provider: &'static str,
    pub external_id: String,
    /// What the account may be known by from before: the first of them that exists is moved
    /// to `external_id`, unless an account with that one exists.
    pub former_ids: Vec<String>,
    pub username: String,
    pub display_name: String,
    pub groups: Vec<String>,
}

/// Somebody whose identity is confirmed, but who has no session yet.
pub struct SignedIn {
    person: Uuid,
    /// Of a local account, the one that the password was compared with.
    password_hash: Option<String>,
    /// Of others, what the provider knows the person by.
    external_id: Option<String>,
}

/// A password that somebody tries, with the limit on wrong ones.
pub struct Guess<'a> {
    accounts: &'a dyn Accounts,
    username: &'a str,
    password: &'a str,
}

impl Guess<'_> {
    /// The name that was typed, and the one of the account. A directory can find the same
    /// account by several names, which count together.
    fn names(&self, account: &str) -> BTreeSet<String> {
        [self.username, account].map(String::from).into()
    }

    /// Before the password is compared.
    async fn allow(&self, account: &str) -> Result<()> {
        for name in self.names(account) {
            if self.accounts.failed_sign_ins(&name, FAILURE_MINUTES).await? >= MAX_FAILURES {
                return Err(Error::TooManyAttempts);
            }
        }
        Ok(())
    }

    /// Stores a failure, and returns the answer to it.
    async fn fail(&self, account: &str) -> Error {
        let mut answer = Error::InvalidCredentials;
        for name in self.names(account) {
            if let Err(error) = self.accounts.sign_in_failed(&name).await {
                answer = error.into();
            }
        }
        answer
    }

    /// After the password was compared, before anything takes longer for a right one. Many
    /// guesses at the same moment all start below the limit. After the others have reached it,
    /// every one gets the same answer, so that nobody learns which one was right.
    async fn settle(&self, account: &str, right: bool) -> Result<()> {
        self.allow(account).await?;
        if right { Ok(()) } else { Err(self.fail(account).await) }
    }
}

/// Checks a password against the directory or the local accounts.
pub async fn login(app: &App, method: &str, username: &str, password: &str) -> Result<SignedIn> {
    let username = username.trim().to_lowercase();
    // A name that is too long to store its failures is nobody's.
    let nobody = username.is_empty() || username.chars().count() > LONGEST_NAME;
    if nobody || password.is_empty() {
        return Err(Error::InvalidCredentials);
    }
    let guess = Guess { accounts: &*app.db, username: &username, password };
    guess.allow(&username).await?;
    match (method, &app.providers.directory) {
        ("local", _) => login_local(&guess).await,
        ("ldap", Some(directory)) => {
            static GATE: Semaphore = Semaphore::const_new(directory::SIMULTANEOUS);
            directory::login(&**directory, &GATE, &guess).await
        }
        _ => Err(Error::Invalid(Message::UnknownSignInMethod)),
    }
}

async fn login_local(guess: &Guess<'_>) -> Result<SignedIn> {
    let row = guess.accounts.local_account(guess.username).await?;
    let (id, hash) = row.map_or((None, None), |(id, hash)| (Some(id), hash));
    let password = guess.password.to_owned();
    // Each check needs 19 MiB, and everybody can ask for one.
    static CHECKS: Semaphore = Semaphore::const_new(4);
    let permit = tokio::time::timeout(Duration::from_secs(10), CHECKS.acquire())
        .await
        .map_err(|_| Error::Unavailable("too many sign-ins at once".into()))?
        .map_err(|e| Error::Internal(e.to_string()))?;
    // Others may have reached the limit during the wait.
    guess.allow(guess.username).await?;
    // Hashing is slow on purpose and must not block other requests.
    let check = move || {
        let _permit = permit;
        verify_password(&password, hash.as_deref()).then_some(hash)
    };
    let password_hash =
        tokio::task::spawn_blocking(check).await.map_err(|e| Error::Internal(e.to_string()))?;
    guess.settle(guess.username, id.is_some() && password_hash.is_some()).await?;
    match (id, password_hash) {
        (Some(person), Some(password_hash)) => {
            Ok(SignedIn { person, password_hash, external_id: None })
        }
        _ => Err(Error::InvalidCredentials),
    }
}

/// Creates or updates the account of a directory user.
pub async fn register(accounts: &dyn Accounts, identity: Identity) -> Result<SignedIn> {
    let groups: Vec<String> = identity.groups.iter().map(|g| g.to_lowercase()).collect();
    for former in &identity.former_ids {
        accounts.rename_identity(identity.provider, former, &identity.external_id).await?;
    }
    let account = NewIdentity {
        provider: identity.provider,
        external_id: &identity.external_id,
        username: &identity.username,
        display_name: &identity.display_name,
        groups: &groups,
    };
    let (id, disabled) = accounts.save_identity(&account).await?;
    match disabled {
        true => Err(Error::InvalidCredentials),
        false => {
            let external_id = Some(identity.external_id);
            Ok(SignedIn { person: id, password_hash: None, external_id })
        }
    }
}

/// Starts a session and returns the `Set-Cookie` value.
pub async fn start_session(app: &App, who: SignedIn) -> Result<String> {
    let session = secret("");
    let mut tx = app.db.begin().await?;
    let user = who.person;
    let new = NewSession {
        hash: &sha256(&session),
        person: user,
        password_hash: who.password_hash.as_deref(),
        external_id: who.external_id.as_deref(),
        hours: SESSION_HOURS,
    };
    if !tx.start_session(&new).await? {
        return Err(Error::InvalidCredentials);
    }
    let person = tx.person(user).await?;
    let name = format!("{} ({})", person.username, person.provider);
    // The log of the operator is kept for good, so it does not hold the people
    // of the public service.
    if person.provider != "github" || tx.belongs_to(user, OPERATOR).await? {
        let entry =
            AuditEntry { actor: &name, action: "auth.login", target: &name, ..Default::default() };
        audit(&mut *tx, entry).await?;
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
    pub async fn finish(&self, accounts: &dyn Accounts) -> Result<()> {
        let first = accounts.finish_flow(&sha256(self.state())).await?;
        first.then_some(()).ok_or(Error::InvalidCredentials)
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
        let grant = Grant::new(role, project.map(Into::into), environment.map(Into::into));
        Principal {
            id: String::new(),
            person: None,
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
    fn tokens_never_exceed_their_owner() {
        let grant = |role, project: Option<&str>, environment: Option<&str>| {
            Grant::new(role, project.map(Into::into), environment.map(Into::into))
        };
        let token = grant(Role::Admin, None, None);
        // A smaller role of the owner makes the token smaller.
        let owner = [grant(Role::Editor, None, None)];
        assert_eq!(limited_to(&token, &owner), owner);
        // A smaller scope of the owner too.
        let owner = [grant(Role::Admin, Some("a"), None)];
        assert_eq!(limited_to(&token, &owner), owner);
        // A token of one project does not reach another project of the owner.
        let token = grant(Role::Editor, Some("a"), Some("dev"));
        let owner = [grant(Role::Admin, Some("b"), None), grant(Role::Viewer, Some("a"), None)];
        assert_eq!(limited_to(&token, &owner), [grant(Role::Viewer, Some("a"), Some("dev"))]);
        // Without any right of the owner nothing is left.
        assert!(limited_to(&token, &[]).is_empty());
        let owner = [grant(Role::Admin, Some("a"), Some("prod"))];
        assert!(limited_to(&token, &owner).is_empty());
    }

    #[test]
    fn permissions_follow_the_scope() {
        let mut principal = principal(Role::Admin, Some("a"), None);
        // An administrator of one project manages its members, not those of all.
        assert!(principal.permits(Permission::MembersManage, Some("a"), Some("prod")));
        assert!(!principal.permits(Permission::MembersManage, None, None));
        assert!(!principal.permits(Permission::MembersManage, Some("b"), None));
        assert!(principal.permits_somewhere(Permission::MembersManage));
        // Nobody gives what they do not have.
        assert!(principal.holds(Role::Editor.permissions(), Some("a"), None));
        principal.grants[0].permissions = Role::Editor.permissions();
        assert!(!principal.holds(Role::Admin.permissions(), Some("a"), None));
        assert!(principal.require_to_give(Role::Approver.permissions(), Some("a"), None).is_err());
        // A token with fewer permissions than its role.
        let token = Grant {
            permissions: Permissions::of(&[Permission::AuditRead]),
            ..Grant::new(Role::Admin, None, None)
        };
        let owner =
            [Grant::new(Role::Editor, None, None), Grant::new(Role::Admin, Some("a".into()), None)];
        let limited = limited_to(&token, &owner);
        assert_eq!(limited[0].permissions, Permissions::NONE);
        assert_eq!(limited[1].permissions, Permissions::of(&[Permission::AuditRead]));
        assert_eq!(Permissions::of(&[Permission::AuditRead]).largest_role_within(), Role::Viewer);
        assert_eq!(Role::Approver.permissions().largest_role_within(), Role::Approver);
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
