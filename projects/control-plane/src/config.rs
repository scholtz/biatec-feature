use std::net::SocketAddr;

use anyhow::{Context, Result, bail};
use biatec_signing::Signer;

use crate::api::scim;
use crate::webhooks::Targets;

/// Settings, read from environment variables.
pub struct Config {
    /// `DATABASE_URL`
    pub database_url: String,
    /// `HTTP_ADDR`: management API.
    pub http_addr: SocketAddr,
    /// `GRPC_ADDR`: synchronisation with edges.
    pub grpc_addr: SocketAddr,
    /// `INTERNAL_ADDR`: probes and metrics.
    pub internal_addr: SocketAddr,
    /// `BOOTSTRAP_ADMIN_PASSWORD`: creates the local user `admin` on the first
    /// start.
    pub bootstrap_password: Option<String>,
    /// `ADMIN_GROUP`: directory group that receives the admin role.
    pub admin_group: Option<String>,
    /// `SELF_ENVIRONMENT`: environment that controls this product's own flags.
    pub self_environment: String,
    /// `SIGNING_KEY`: signs the snapshots, 32 random bytes in Base64.
    pub signer: Option<Signer>,
    /// `WEBHOOK_PRIVATE_NETWORK`: webhooks of the operator's own organization may also reach
    /// private addresses, and without TLS.
    pub webhook_targets: Targets,
    pub auth: AuthConfig,
    pub providers: ProviderConfig,
}

/// The providers that people sign in with, besides the local accounts.
#[derive(Default)]
pub struct ProviderConfig {
    pub ldap: Option<LdapConfig>,
    pub oidc: Option<OidcConfig>,
    pub github: Option<GithubConfig>,
}

pub struct AuthConfig {
    /// `COOKIE_SECURE`: set to `false` only for local use without TLS.
    pub cookie_secure: bool,
    /// `SIGN_UP`: whether everybody who can sign in may create an organization.
    pub sign_up: bool,
    /// `MAX_ORGANIZATIONS`: sign-up closes at this number. Every edge has the
    /// flags of all of them in memory.
    pub max_organizations: i64,
    pub links: Links,
    /// Where an identity provider manages the accounts, below `PUBLIC_URL`. `None` without
    /// OpenID Connect, as only its accounts can be managed.
    pub scim_url: Option<String>,
}

/// Addresses that the GUI shows.
#[derive(Clone, Default, serde::Serialize)]
pub struct Links {
    /// `PUBLIC_EDGE_URL`: where applications reach the edges.
    /// `{environment}` stands for the key of the environment.
    pub edge_url: Option<String>,
    /// `TERMS_URL` and `PRIVACY_URL`: shown before somebody signs up.
    pub terms_url: Option<String>,
    pub privacy_url: Option<String>,
}

#[derive(Clone)]
pub struct LdapConfig {
    /// `LDAP_URL`: `ldaps://host` or `ldap://host`.
    pub url: String,
    /// `LDAP_STARTTLS`
    pub starttls: bool,
    /// `LDAP_CA_FILE`
    pub ca: Option<Vec<u8>>,
    /// `LDAP_BIND_DN` and `LDAP_BIND_PASSWORD`: account that searches users.
    pub bind_dn: String,
    pub bind_password: String,
    /// `LDAP_BASE_DN`
    pub base_dn: String,
    /// `LDAP_USER_FILTER`: `{username}` is replaced.
    pub user_filter: String,
    /// `LDAP_GROUP_FILTER`: `{dn}` is replaced by the user's DN.
    pub group_filter: String,
    /// `LDAP_GROUP_ATTRIBUTE`
    pub group_attribute: String,
}

#[derive(Clone)]
pub struct OidcConfig {
    /// `OIDC_ISSUER`
    pub issuer: String,
    /// `OIDC_CLIENT_ID` and `OIDC_CLIENT_SECRET`
    pub client_id: String,
    pub client_secret: String,
    /// `PUBLIC_URL`: address of the GUI, used for the redirect.
    pub public_url: String,
    /// `OIDC_GROUPS_CLAIM`: `groups`, or `roles` for Entra ID app roles.
    pub groups_claim: String,
    /// `OIDC_ID_CLAIM`: identifies the person. `sub`, or `oid` for Entra ID, where `sub` is
    /// another one in every application, so that SCIM cannot know it.
    pub id_claim: String,
    /// `OIDC_SCOPES`
    pub scopes: String,
}

#[derive(Clone)]
pub struct GithubConfig {
    /// `GITHUB_CLIENT_ID` and `GITHUB_CLIENT_SECRET` of an OAuth app.
    pub client_id: String,
    pub client_secret: String,
    /// `PUBLIC_URL`: address of the GUI, used for the redirect.
    pub public_url: String,
    /// `GITHUB_URL` and `GITHUB_API_URL`: only for GitHub Enterprise Server.
    pub url: String,
    pub api_url: String,
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

pub fn signer_from_env() -> Result<Option<Signer>> {
    var("SIGNING_KEY").map(|key| key.parse()).transpose().context("SIGNING_KEY")
}

fn required(name: &str) -> Result<String> {
    var(name).with_context(|| format!("{name} is required"))
}

fn flag(name: &str, default: bool) -> Result<bool> {
    match var(name).as_deref() {
        None => Ok(default),
        Some("true") => Ok(true),
        Some("false") => Ok(false),
        Some(other) => bail!("{name} must be true or false, not '{other}'"),
    }
}

fn address(name: &str, default: &str) -> Result<SocketAddr> {
    var(name).as_deref().unwrap_or(default).parse().with_context(|| format!("{name} is invalid"))
}

/// Whoever can change such a claim would get the account of somebody else.
fn id_claim(name: Option<String>) -> Result<String> {
    let name = name.unwrap_or_else(|| "sub".into());
    // Such as `preferred_username`, `email` and `upn`.
    let lower = name.to_lowercase();
    let changeable = lower.ends_with("name")
        || ["mail", "phone"].iter().any(|part| lower.contains(part))
        || ["login", "profile", "upn", "website"].contains(&lower.as_str());
    if changeable {
        bail!("OIDC_ID_CLAIM must be a claim that never changes, such as sub or oid, not '{name}'");
    }
    Ok(name)
}

const AD_USER_FILTER: &str = "(&(objectCategory=person)(objectClass=user)\
    (|(sAMAccountName={username})(userPrincipalName={username})))";
/// LDAP_MATCHING_RULE_IN_CHAIN also finds groups of groups.
const AD_GROUP_FILTER: &str = "(&(objectClass=group)(member:1.2.840.113556.1.4.1941:={dn}))";

impl Config {
    pub fn from_env() -> Result<Self> {
        let ldap = match var("LDAP_URL") {
            None => None,
            Some(url) => Some(LdapConfig {
                url,
                starttls: flag("LDAP_STARTTLS", false)?,
                ca: var("LDAP_CA_FILE")
                    .map(|path| std::fs::read(&path).with_context(|| path))
                    .transpose()?,
                bind_dn: required("LDAP_BIND_DN")?,
                bind_password: required("LDAP_BIND_PASSWORD")?,
                base_dn: required("LDAP_BASE_DN")?,
                user_filter: var("LDAP_USER_FILTER").unwrap_or_else(|| AD_USER_FILTER.into()),
                group_filter: var("LDAP_GROUP_FILTER").unwrap_or_else(|| AD_GROUP_FILTER.into()),
                group_attribute: var("LDAP_GROUP_ATTRIBUTE")
                    .unwrap_or_else(|| "sAMAccountName".into()),
            }),
        };
        let oidc = match var("OIDC_ISSUER") {
            None => None,
            Some(issuer) => Some(OidcConfig {
                issuer,
                client_id: required("OIDC_CLIENT_ID")?,
                client_secret: required("OIDC_CLIENT_SECRET")?,
                public_url: required("PUBLIC_URL")?.trim_end_matches('/').to_owned(),
                groups_claim: var("OIDC_GROUPS_CLAIM").unwrap_or_else(|| "groups".into()),
                id_claim: id_claim(var("OIDC_ID_CLAIM"))?,
                scopes: var("OIDC_SCOPES").unwrap_or_else(|| "openid profile email".into()),
            }),
        };
        let address_of = |name: &str, default: &str| {
            var(name).unwrap_or_else(|| default.into()).trim_end_matches('/').to_owned()
        };
        let github = match var("GITHUB_CLIENT_ID") {
            None => None,
            Some(client_id) => Some(GithubConfig {
                client_id,
                client_secret: required("GITHUB_CLIENT_SECRET")?,
                public_url: required("PUBLIC_URL")?.trim_end_matches('/').to_owned(),
                url: address_of("GITHUB_URL", "https://github.com"),
                api_url: address_of("GITHUB_API_URL", "https://api.github.com"),
            }),
        };
        let scim_url = oidc.as_ref().map(|oidc| format!("{}{}", oidc.public_url, scim::PATH));
        Ok(Self {
            database_url: required("DATABASE_URL")?,
            http_addr: address("HTTP_ADDR", "0.0.0.0:8080")?,
            grpc_addr: address("GRPC_ADDR", "0.0.0.0:9090")?,
            internal_addr: address("INTERNAL_ADDR", "0.0.0.0:9100")?,
            bootstrap_password: var("BOOTSTRAP_ADMIN_PASSWORD"),
            admin_group: var("ADMIN_GROUP"),
            self_environment: var("SELF_ENVIRONMENT").unwrap_or_else(|| "production".into()),
            signer: signer_from_env()?,
            webhook_targets: Targets { private: flag("WEBHOOK_PRIVATE_NETWORK", false)? },
            auth: AuthConfig {
                cookie_secure: flag("COOKIE_SECURE", true)?,
                sign_up: flag("SIGN_UP", false)?,
                max_organizations: match var("MAX_ORGANIZATIONS") {
                    None => 200,
                    Some(number) => number.parse().context("MAX_ORGANIZATIONS is not a number")?,
                },
                links: Links {
                    edge_url: var("PUBLIC_EDGE_URL"),
                    terms_url: var("TERMS_URL"),
                    privacy_url: var("PRIVACY_URL"),
                },
                scim_url,
            },
            providers: ProviderConfig { ldap, oidc, github },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn people_are_not_known_by_what_they_can_change() {
        assert_eq!(id_claim(None).unwrap(), "sub");
        assert_eq!(id_claim(Some("oid".into())).unwrap(), "oid");
        for name in ["email", "UPN", "name", "cognito:username", "given_name", "phone_number"] {
            assert!(id_claim(Some(name.into())).is_err(), "{name}");
        }
    }
}
