//! Active Directory and other LDAP directories.

use std::sync::Arc;
use std::time::Duration;

use ldap3::{LdapConnAsync, LdapConnSettings, Scope, SearchEntry, ldap_escape};
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use rustls::{ClientConfig, RootCertStore};

use super::Identity;
use crate::config::LdapConfig;
use crate::error::{Error, Result};

/// "Invalid credentials"
const INVALID_CREDENTIALS: u32 = 49;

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

/// Calls `settle` with the name of the account and whether the password is right, before
/// anything takes longer for a right one. Goes on only if that succeeds.
pub async fn authenticate(
    config: &LdapConfig,
    username: &str,
    password: &str,
    settle: impl AsyncFnOnce(&str, bool) -> Result<()>,
) -> Result<Identity> {
    let (connection, mut ldap) =
        LdapConnAsync::with_settings(settings(config)?, &config.url).await.map_err(unavailable)?;
    let driver = tokio::spawn(async move {
        let _ = connection.drive().await;
    });
    let result = lookup(config, &mut ldap, username, password, settle).await;
    let _ = ldap.unbind().await;
    driver.abort();
    result
}

async fn lookup(
    config: &LdapConfig,
    ldap: &mut ldap3::Ldap,
    username: &str,
    password: &str,
    settle: impl AsyncFnOnce(&str, bool) -> Result<()>,
) -> Result<Identity> {
    let service = async |ldap: &mut ldap3::Ldap| -> Result<()> {
        let bind = ldap.simple_bind(&config.bind_dn, &config.bind_password).await;
        bind.and_then(|r| r.success()).map(|_| ()).map_err(unavailable)
    };
    service(ldap).await?;

    let filter = config.user_filter.replace("{username}", &ldap_escape(username));
    let attributes = vec!["sAMAccountName", "uid", "displayName", "cn"];
    let (entries, _) = ldap
        .search(&config.base_dn, Scope::Subtree, &filter, attributes)
        .await
        .and_then(|r| r.success())
        .map_err(unavailable)?;
    // More than one match would leave open who is signing in.
    let mut users = entries.into_iter().filter(|e| !e.is_ref()).map(SearchEntry::construct);
    let (Some(user), None) = (users.next(), users.next()) else {
        settle(username, false).await?;
        return Err(Error::InvalidCredentials);
    };
    // The directory can find the same person by several names.
    let account = first(&user, "sAMAccountName").or_else(|| first(&user, "uid"));
    let username = account.unwrap_or_else(|| username.to_owned()).to_lowercase();

    let bind = ldap.simple_bind(&user.dn, password).await.map_err(unavailable)?;
    match bind.rc {
        0 => settle(&username, true).await?,
        INVALID_CREDENTIALS => {
            settle(&username, false).await?;
            return Err(Error::InvalidCredentials);
        }
        _ => return Err(unavailable(bind)),
    }

    // Users often may not read groups, so search as the service account.
    service(ldap).await?;
    let filter = config.group_filter.replace("{dn}", &ldap_escape(user.dn.as_str()));
    let (entries, _) = ldap
        .search(&config.base_dn, Scope::Subtree, &filter, vec![&config.group_attribute])
        .await
        .and_then(|r| r.success())
        .map_err(unavailable)?;
    let groups = entries
        .into_iter()
        .filter(|e| !e.is_ref())
        .filter_map(|e| first(&SearchEntry::construct(e), &config.group_attribute))
        .collect();

    Ok(Identity {
        provider: "ldap",
        external_id: username.clone(),
        display_name: first(&user, "displayName")
            .or_else(|| first(&user, "cn"))
            .unwrap_or_else(|| username.clone()),
        username,
        groups,
    })
}

fn first(entry: &SearchEntry, attribute: &str) -> Option<String> {
    let found = entry.attrs.iter().find(|(name, _)| name.eq_ignore_ascii_case(attribute));
    found.and_then(|(_, values)| values.first().cloned())
}
