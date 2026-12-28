use std::net::SocketAddr;
use std::str::FromStr;

use anyhow::{Context, Result, bail};
use biatec_signing::Signer;

use crate::api::scim;
use crate::billing::{self, Prices, Seller, Vat};
use crate::mail::{MailConfig, Provider};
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
    /// `MAIL_PROVIDER`: `smtp` or `sendgrid`. `None` sends no messages.
    pub mail: Option<MailConfig>,
    /// `BILLING_IBAN` and the settings of `billing_from_env`. `None` bills nobody.
    pub billing: Option<billing::Settings>,
}

/// The providers that people sign in with, besides the local accounts.
#[derive(Default)]
pub struct ProviderConfig {
    pub ldap: Option<LdapConfig>,
    pub oidc: Option<OidcConfig>,
    pub github: Option<GithubConfig>,
}

#[derive(Clone)]
pub struct AuthConfig {
    /// `COOKIE_SECURE`: set to `false` only for local use without TLS.
    pub cookie_secure: bool,
    /// `SIGN_UP`: whether everybody who can sign in may create an organization.
    pub sign_up: bool,
    /// `MAX_ORGANIZATIONS`: sign-up closes at this number. Every edge has the
    /// flags of all of them in memory.
    pub max_organizations: i64,
    pub links: Links,
    /// `PUBLIC_URL`: address of the GUI, for the links in messages. Required for them.
    pub public_url: Option<String>,
    /// `MAIL_NEW_ORGANIZATION_HOURS`: an organization that others created sends no mail before
    /// it is this old, so that deleting and creating one again gives no new daily allowance.
    pub mail_wait: std::time::Duration,
    /// `None` without OpenID Connect, as only its accounts can be managed.
    pub scim: Option<ScimConfig>,
}

/// How an identity provider manages the accounts.
#[derive(Clone)]
pub struct ScimConfig {
    /// Address of the interface, below `PUBLIC_URL`.
    pub url: String,
    /// What `externalId` contains, the same as for OpenID Connect.
    pub id_claim: IdClaim,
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
    pub id_claim: IdClaim,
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

/// `MAIL_PROVIDER=smtp` needs `SMTP_URL`, `sendgrid` needs `SENDGRID_API_KEY`. Both need
/// `MAIL_FROM` and `PUBLIC_URL`, for the links in the messages.
fn mail_from_env() -> Result<Option<MailConfig>> {
    let provider = match var("MAIL_PROVIDER").as_deref() {
        None | Some("none") => return Ok(None),
        Some("smtp") => Provider::Smtp { url: required("SMTP_URL")? },
        Some("sendgrid") => Provider::SendGrid {
            key: required("SENDGRID_API_KEY")?,
            url: var("SENDGRID_URL").unwrap_or_else(|| "https://api.sendgrid.com".into()),
        },
        Some(other) => bail!("MAIL_PROVIDER must be smtp, sendgrid or none, not '{other}'"),
    };
    required("PUBLIC_URL")?;
    Ok(Some(MailConfig { provider, from: required("MAIL_FROM")?, name: var("MAIL_FROM_NAME") }))
}

fn number<T: FromStr>(name: &str, default: T) -> Result<T> {
    match var(name) {
        None => Ok(default),
        Some(value) => value.parse().ok().with_context(|| format!("{name} is not a number")),
    }
}

fn not_negative(name: &str, default: i64) -> Result<i64> {
    let value = number(name, default)?;
    if value < 0 {
        bail!("{name} must not be negative");
    }
    Ok(value)
}

/// `BILLING_IBAN` turns billing on. It needs the seller, `BILLING_SELLER_NAME`, `_ADDRESS`
/// and `_ID`, and the addresses of the terms and the privacy statement.
fn billing_from_env() -> Result<Option<billing::Settings>> {
    let Some(iban) = var("BILLING_IBAN") else { return Ok(None) };
    for name in ["TERMS_URL", "PRIVACY_URL", "PUBLIC_URL"] {
        required(name)?;
    }
    let optional = |name: &str| var(name).unwrap_or_default();
    let vat = match var("BILLING_VAT").as_deref() {
        None | Some("none") => Vat::None,
        Some("7a") => Vat::Registered7a,
        // A payer of VAT has to add it, which this program does not do.
        Some(other) => bail!("BILLING_VAT must be none or 7a, not '{other}'"),
    };
    let vat_id = optional("BILLING_SELLER_VAT_ID");
    if vat == Vat::Registered7a && vat_id.is_empty() {
        bail!("BILLING_SELLER_VAT_ID is required with BILLING_VAT=7a");
    }
    let countries: Vec<String> = var("BILLING_COUNTRIES")
        .unwrap_or_else(|| "SK".into())
        .split(',')
        .map(|country| country.trim().to_ascii_uppercase())
        .collect();
    if countries.iter().any(|c| c.len() != 2 || !c.bytes().all(|b| b.is_ascii_uppercase())) {
        bail!("BILLING_COUNTRIES must be codes of two letters, such as SK,CZ");
    }
    if vat == Vat::None && countries.iter().any(|country| country != "SK") {
        bail!("BILLING_COUNTRIES: a sale to another country needs BILLING_VAT=7a");
    }
    let prices = Prices::default();
    let tiers = match var("BILLING_PRICES") {
        None => prices.tiers,
        Some(text) => Prices::parse_tiers(&text).context("BILLING_PRICES is invalid")?,
    };
    Ok(Some(billing::Settings {
        seller: Seller {
            name: required("BILLING_SELLER_NAME")?,
            address: required("BILLING_SELLER_ADDRESS")?,
            registration_id: required("BILLING_SELLER_ID")?,
            tax_id: optional("BILLING_SELLER_TAX_ID"),
            vat_id,
            register: optional("BILLING_SELLER_REGISTER"),
            iban,
            swift: optional("BILLING_SWIFT"),
        },
        vat,
        countries,
        due_days: number("BILLING_DUE_DAYS", 14)?,
        prices: Prices {
            free: not_negative("BILLING_FREE_REQUESTS", prices.free)?,
            tiers,
            minimum_cents: not_negative("BILLING_MINIMUM_CENTS", prices.minimum_cents)?,
        },
        note: optional("BILLING_NOTE"),
    }))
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

/// The claim of OpenID Connect that identifies a person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdClaim(String);

impl Default for IdClaim {
    fn default() -> Self {
        Self("sub".into())
    }
}

impl IdClaim {
    pub fn name(&self) -> &str {
        &self.0
    }

    /// What the account of this person is known by. It names the claim, because the `sub` of one
    /// person can be the employee number of another. `sub` came first and has no name.
    pub fn key(&self, value: &str) -> String {
        match self.0.as_str() {
            "sub" => value.into(),
            claim => format!("{claim}={value}"),
        }
    }

    /// The value in such a key. `None` when the key is from another claim.
    pub fn value<'a>(&self, key: &'a str) -> Option<&'a str> {
        match self.0.as_str() {
            "sub" => Some(key),
            claim => key.strip_prefix(claim)?.strip_prefix('='),
        }
    }
}

impl FromStr for IdClaim {
    type Err = anyhow::Error;

    /// Whoever can change such a claim would get the account of somebody else.
    fn from_str(name: &str) -> Result<Self> {
        // Such as `preferred_username`, `email` and `upn`.
        let lower = name.to_lowercase();
        let changeable = lower.ends_with("name")
            || ["mail", "phone"].iter().any(|part| lower.contains(part))
            || ["login", "profile", "upn", "website"].contains(&lower.as_str());
        if changeable {
            bail!("it must be a claim that never changes, such as sub or oid, not '{name}'");
        }
        // Everybody would get the same account, or a new one at every sign-in.
        let others = [
            "acr",
            "aio",
            "amr",
            "appid",
            "at_hash",
            "aud",
            "azp",
            "c_hash",
            "client_id",
            "groups",
            "hd",
            "idp",
            "iss",
            "jti",
            "locale",
            "nonce",
            "org_id",
            "rh",
            "roles",
            "s_hash",
            "scope",
            "scp",
            "session_state",
            "sid",
            "tid",
            "token_use",
            "typ",
            "uti",
            "ver",
            "wids",
            "zoneinfo",
        ];
        if others.contains(&lower.as_str()) {
            bail!("'{name}' does not identify a person, choose a claim such as sub or oid");
        }
        // It is stored with every id.
        if name.chars().count() > 200 {
            bail!("it is longer than 200 characters");
        }
        Ok(Self(name.into()))
    }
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
                id_claim: var("OIDC_ID_CLAIM")
                    .map(|name| name.parse().context("OIDC_ID_CLAIM"))
                    .transpose()?
                    .unwrap_or_default(),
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
        let scim = oidc.as_ref().map(|oidc| ScimConfig {
            url: format!("{}{}", oidc.public_url, scim::PATH),
            id_claim: oidc.id_claim.clone(),
        });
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
                public_url: var("PUBLIC_URL").map(|url| url.trim_end_matches('/').to_owned()),
                mail_wait: std::time::Duration::from_secs(
                    3600 * var("MAIL_NEW_ORGANIZATION_HOURS")
                        .map(|hours| hours.parse().context("MAIL_NEW_ORGANIZATION_HOURS"))
                        .transpose()?
                        .unwrap_or(24),
                ),
                scim,
            },
            providers: ProviderConfig { ldap, oidc, github },
            mail: mail_from_env()?,
            billing: billing_from_env()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_claim_identifies_one_person_for_good() {
        let sub = IdClaim::default();
        assert_eq!((sub.name(), sub.key("1"), sub.value("1")), ("sub", "1".into(), Some("1")));
        let oid = "oid".parse::<IdClaim>().unwrap();
        assert_eq!((oid.name(), oid.key("1")), ("oid", "oid=1".into()));
        assert_eq!(
            (oid.value("oid=1"), oid.value("1"), oid.value("oid1")),
            (Some("1"), None, None)
        );
        assert!("x".repeat(201).parse::<IdClaim>().is_err());
        for name in
            ["email", "UPN", "name", "cognito:username", "given_name", "phone_number", "tid", "sid"]
        {
            assert!(name.parse::<IdClaim>().is_err(), "{name}");
        }
    }
}
