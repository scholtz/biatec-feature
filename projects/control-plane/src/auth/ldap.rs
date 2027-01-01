//! Active Directory and other LDAP directories.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ldap3::{LdapConnAsync, LdapConnSettings, Scope, SearchEntry, ldap_escape};
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use rustls::{ClientConfig, RootCertStore};
use tokio::task::JoinSet;

use super::directory::{Connection, Directory, Entry};
use crate::config::LdapConfig;
use crate::error::{Error, Result};

const INVALID_CREDENTIALS: u32 = 49;
/// "Constraint violation" and "unwilling to perform", which some directories use for
/// accounts that are locked or have expired. Another answer would tell that the password is
/// right.
const REFUSED: [u32; 2] = [19, 53];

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

/// The directory that `LDAP_URL` names.
pub struct Ldap {
    config: Arc<LdapConfig>,
}

impl Ldap {
    pub fn new(config: LdapConfig) -> Self {
        Self { config: Arc::new(config) }
    }
}

#[async_trait]
impl Directory for Ldap {
    async fn connect(&self) -> Result<Box<dyn Connection>> {
        let settings = settings(&self.config)?;
        let connection = LdapConnAsync::with_settings(settings, &self.config.url);
        let (connection, ldap) = connection.await.map_err(unavailable)?;
        let mut driver = JoinSet::new();
        driver.spawn(async move {
            let _ = connection.drive().await;
        });
        Ok(Box::new(Bound { config: self.config.clone(), ldap, _driver: driver }))
    }
}

struct Bound {
    config: Arc<LdapConfig>,
    ldap: ldap3::Ldap,
    /// Moves the bytes, and ends together with this.
    _driver: JoinSet<()>,
}

impl Bound {
    /// Users often may not search, so that is done as the service account.
    async fn search(&mut self, filter: &str, attributes: &[&str]) -> Result<Vec<SearchEntry>> {
        let LdapConfig { bind_dn, bind_password, base_dn, .. } = &*self.config;
        let bind = self.ldap.simple_bind(bind_dn, bind_password).await.map_err(unavailable)?;
        bind.success().map_err(unavailable)?;
        let found = self.ldap.search(base_dn, Scope::Subtree, filter, attributes).await;
        let (entries, _) = found.map_err(unavailable)?.success().map_err(unavailable)?;
        Ok(entries.into_iter().filter(|e| !e.is_ref()).map(SearchEntry::construct).collect())
    }
}

#[async_trait]
impl Connection for Bound {
    async fn find(&mut self, username: &str) -> Result<Option<Entry>> {
        let filter = self.config.user_filter.replace("{username}", &ldap_escape(username));
        let attributes = [
            "sAMAccountName",
            "uid",
            "displayName",
            "cn",
            "objectGUID",
            "entryUUID",
            "nsUniqueId",
            "ipaUniqueID",
            "createTimestamp",
        ];
        let mut users = self.search(&filter, &attributes).await?.into_iter();
        let (Some(user), None) = (users.next(), users.next()) else { return Ok(None) };
        Ok(Some(Entry {
            unique: unique(&user),
            name: first(&user, "sAMAccountName").or_else(|| first(&user, "uid")),
            display_name: first(&user, "displayName").or_else(|| first(&user, "cn")),
            id: user.dn,
        }))
    }

    async fn accepts(&mut self, entry: &Entry, password: &str) -> Result<bool> {
        // LDAP treats this as an anonymous bind and lets it succeed.
        if password.is_empty() {
            return Ok(false);
        }
        let bind = self.ldap.simple_bind(&entry.id, password).await.map_err(unavailable)?;
        match bind.rc {
            0 => Ok(true),
            INVALID_CREDENTIALS => Ok(false),
            code if REFUSED.contains(&code) => {
                // For the operator: the password may be right.
                tracing::warn!(%bind, "the directory refuses a sign-in");
                Ok(false)
            }
            _ => Err(unavailable(bind)),
        }
    }

    async fn groups(&mut self, entry: &Entry) -> Result<Vec<String>> {
        let filter = self.config.group_filter.replace("{dn}", &ldap_escape(entry.id.as_str()));
        let attribute = self.config.group_attribute.clone();
        let groups = self.search(&filter, &[&attribute]).await?;
        Ok(groups.iter().filter_map(|group| first(group, &attribute)).collect())
    }

    async fn close(&mut self) {
        let _ = self.ldap.unbind().await;
    }
}

/// The ids of the entry, the best first. Active Directory has the `objectGUID` as bytes,
/// other directories the `entryUUID`, the `nsUniqueId` or the `ipaUniqueID` as text. Bytes
/// that happen to be text are still bytes: the `objectGUID` is always hex.
///
/// The last is when the entry was made, which together with the name tells a new person from
/// a deleted one of the same name. Without a name to go with it, there is none: where the
/// entry is in the tree can change.
fn unique(entry: &SearchEntry) -> Vec<String> {
    let filled = |name| first(entry, name).filter(|value| !value.is_empty());
    let guid = || {
        let bytes =
            entry.bin_attrs.iter().find(|(name, _)| name.eq_ignore_ascii_case("objectGUID"));
        let bytes = bytes.and_then(|(_, values)| values.first().cloned());
        let text = first(entry, "objectGUID").map(String::into_bytes);
        let bytes = bytes.or(text).filter(|bytes| !bytes.is_empty())?;
        Some(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
    };
    let created = || {
        let name = filled("sAMAccountName").or_else(|| filled("uid"))?;
        Some(format!("created:{}:{name}", filled("createTimestamp")?))
    };
    let ids = [filled("entryUUID"), guid(), filled("nsUniqueId"), filled("ipaUniqueID"), created()];
    ids.into_iter().flatten().collect()
}

fn first(entry: &SearchEntry, attribute: &str) -> Option<String> {
    let found = entry.attrs.iter().find(|(name, _)| name.eq_ignore_ascii_case(attribute));
    found.and_then(|(_, values)| values.first().cloned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(attrs: &[(&str, &str)], bin_attrs: &[(&str, &[u8])]) -> SearchEntry {
        SearchEntry {
            dn: "CN=Alice".into(),
            attrs: attrs.iter().map(|(k, v)| (k.to_string(), vec![v.to_string()])).collect(),
            bin_attrs: bin_attrs.iter().map(|(k, v)| (k.to_string(), vec![v.to_vec()])).collect(),
        }
    }

    #[test]
    fn the_id_that_stays_is_found_in_either_kind_of_directory() {
        let best = |entry: &SearchEntry| unique(entry).into_iter().next();
        let uuid = entry(&[("entryUUID", "0b2f-aa")], &[]);
        assert_eq!(best(&uuid).as_deref(), Some("0b2f-aa"));
        let guid = entry(&[], &[("objectGUID", &[0xde, 0xad, 0x00, 0x01])]);
        assert_eq!(best(&guid).as_deref(), Some("dead0001"));
        let named = entry(&[], &[("OBJECTGUID", &[1, 2])]);
        assert_eq!(best(&named).as_deref(), Some("0102"));
        // Bytes that happen to be text are hex too, also with a NUL.
        let text = entry(&[("objectGUID", "a\0b")], &[]);
        assert_eq!(best(&text).as_deref(), Some("610062"));
        let none = entry(&[("entryUUID", "")], &[("objectGUID", &[])]);
        assert_eq!(best(&none), None);
        // What an account may have followed before stays known, the best first.
        let both = entry(&[("nsuniqueid", "1a-2b"), ("objectGUID", "ab")], &[]);
        assert_eq!(unique(&both), ["6162", "1a-2b"]);
        // A new entry of the same name is another person.
        let made = |at| unique(&entry(&[("uid", "eva"), ("createTimestamp", at)], &[]));
        assert_eq!(made("20270101000000Z"), ["created:20270101000000Z:eva"]);
        assert_ne!(made("20270101000000Z"), made("20280101000000Z"));
        assert!(unique(&entry(&[("createTimestamp", "x")], &[])).is_empty());
    }
}
