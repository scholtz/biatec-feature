//! Active Directory and other LDAP directories.

use std::sync::Arc;
use std::time::Duration;

use ldap3::{LdapConnAsync, LdapConnSettings, Scope, SearchEntry, ldap_escape};
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use rustls::{ClientConfig, RootCertStore};
use tokio::time::Instant;

use super::{Guess, Identity};
use crate::config::LdapConfig;
use crate::error::{Error, Result};

const INVALID_CREDENTIALS: u32 = 49;
/// Also "constraint violation" and "unwilling to perform", which some directories use for
/// accounts that are locked or have expired. Another answer would tell that the password is
/// right.
const REFUSED: [u32; 3] = [19, INVALID_CREDENTIALS, 53];
/// For all answers of the directory to one sign-in. What is stored here is not part of it.
const PATIENCE: Duration = Duration::from_secs(15);

fn unavailable(error: impl std::fmt::Display) -> Error {
    Error::Unavailable(format!("LDAP: {error}"))
}

fn settings(config: &LdapConfig) -> Result<LdapConnSettings> {
    let mut roots = RootCertStore::empty();
    for certificate in rustls_native_certs::load_native_certs().certs {
        // Individual system certificates may be unusual; skip those.
        let _ = roots.add(certificate);
    }
    if let Some(pem) = &config.ca {
        for certificate in CertificateDer::pem_slice_iter(pem) {
            roots.add(certificate.map_err(unavailable)?).map_err(unavailable)?;
        }
    }
    let provider = Arc::new(crate::tls_provider());
    let tls = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(unavailable)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(LdapConnSettings::new()
        .set_conn_timeout(Duration::from_secs(5))
        .set_starttls(config.starttls)
        .set_config(Arc::new(tls)))
}

async fn answer<T>(
    end: Instant,
    work: impl Future<Output = ldap3::result::Result<T>>,
) -> Result<T> {
    let answer = tokio::time::timeout_at(end, work).await;
    answer.map_err(|_| unavailable("timeout"))?.map_err(unavailable)
}

/// Also returns the name under which failures of the account count.
pub async fn authenticate(config: &LdapConfig, guess: &Guess<'_>) -> Result<(String, Identity)> {
    let end = Instant::now() + PATIENCE;
    let connection = LdapConnAsync::with_settings(settings(config)?, &config.url);
    let (connection, mut ldap) = answer(end, connection).await?;
    let driver = tokio::spawn(async move {
        let _ = connection.drive().await;
    });
    let result = lookup(config, &mut ldap, end, guess).await;
    // Only polite. It would wait for a directory that no longer reads.
    let _ = tokio::time::timeout(Duration::from_secs(1), ldap.unbind()).await;
    driver.abort();
    result
}

async fn lookup(
    config: &LdapConfig,
    ldap: &mut ldap3::Ldap,
    end: Instant,
    guess: &Guess<'_>,
) -> Result<(String, Identity)> {
    let service = async |ldap: &mut ldap3::Ldap| -> Result<()> {
        let bind = answer(end, ldap.simple_bind(&config.bind_dn, &config.bind_password)).await?;
        bind.success().map(|_| ()).map_err(unavailable)
    };
    service(ldap).await?;

    let filter = config.user_filter.replace("{username}", &ldap_escape(guess.username));
    let attributes = vec!["sAMAccountName", "uid", "displayName", "cn"];
    let found = ldap.search(&config.base_dn, Scope::Subtree, &filter, attributes);
    let (entries, _) = answer(end, found).await?.success().map_err(unavailable)?;
    // More than one match would leave open who is signing in.
    let mut users = entries.into_iter().filter(|e| !e.is_ref()).map(SearchEntry::construct);
    let (Some(user), None) = (users.next(), users.next()) else {
        guess.settle(guess.username, false).await?;
        return Err(Error::InvalidCredentials);
    };
    let name = first(&user, "sAMAccountName").or_else(|| first(&user, "uid"));
    let account = name.as_ref().unwrap_or(&user.dn).to_lowercase();
    let username = name.map_or_else(|| guess.username.to_owned(), |name| name.to_lowercase());

    // The directory may lock the account too, for everything else.
    guess.allow(&account).await?;
    let bind = answer(end, ldap.simple_bind(&user.dn, guess.password)).await?;
    match bind.rc {
        0 => guess.settle(&account, true).await?,
        code if REFUSED.contains(&code) => {
            if code != INVALID_CREDENTIALS {
                // For the operator: the password may be right.
                tracing::warn!(%bind, "the directory refuses a sign-in");
            }
            guess.settle(&account, false).await?;
            return Err(Error::InvalidCredentials);
        }
        _ => return Err(unavailable(bind)),
    }

    // Users often may not read groups, so search as the service account.
    service(ldap).await?;
    let filter = config.group_filter.replace("{dn}", &ldap_escape(user.dn.as_str()));
    let attributes = vec![&config.group_attribute];
    let found = ldap.search(&config.base_dn, Scope::Subtree, &filter, attributes);
    let (entries, _) = answer(end, found).await?.success().map_err(unavailable)?;
    let groups = entries
        .into_iter()
        .filter(|e| !e.is_ref())
        .filter_map(|e| first(&SearchEntry::construct(e), &config.group_attribute))
        .collect();

    let identity = Identity {
        provider: "ldap",
        external_id: username.clone(),
        display_name: first(&user, "displayName")
            .or_else(|| first(&user, "cn"))
            .unwrap_or_else(|| username.clone()),
        username,
        groups,
    };
    Ok((account, identity))
}

fn first(entry: &SearchEntry, attribute: &str) -> Option<String> {
    let found = entry.attrs.iter().find(|(name, _)| name.eq_ignore_ascii_case(attribute));
    found.and_then(|(_, values)| values.first().cloned())
}
