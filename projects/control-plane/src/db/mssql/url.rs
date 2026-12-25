//! `mssql://user:password@host:1433/database`, as with the other engines.

use mssql_rs::{AuthMethod, Config, EncryptionLevel};
use percent_encoding::percent_decode_str;
use reqwest::Url;

use crate::db::{Error, Result};

/// The certificate of the server is checked with the authorities that OpenSSL knows, unless
/// `trustServerCertificate=true`. With `serverCertificate=/path`, it has to be the one in
/// that file.
pub fn parse(url: &str) -> Result<Config> {
    // None of the messages has the URL, because of its password.
    let invalid = |what: &str| Error::Other(format!("the database URL has {what}"));
    let url = Url::parse(url).map_err(|error| invalid(&format!("an error: {error}")))?;
    let decode = |text: &str| {
        let text = percent_decode_str(text).decode_utf8();
        text.map(String::from).map_err(|_| invalid("characters that are not UTF-8"))
    };
    let host = url.host_str().ok_or_else(|| invalid("no host"))?;
    let database = decode(url.path().trim_start_matches('/'))?;
    if database.is_empty() {
        return Err(invalid("no name of a database"));
    }
    let password = decode(url.password().unwrap_or_default())?;
    let mut config = Config::new();
    config
        .host(host.trim_matches(['[', ']']))
        .port(url.port().unwrap_or(1433))
        .database(database)
        .authentication(AuthMethod::sql_server(decode(url.username())?, password))
        .encryption(EncryptionLevel::Required)
        // A name can have addresses of which only one answers, as after a failover.
        .multi_subnet_failover(true)
        .application_name("biatec-feature");
    for (option, value) in url.query_pairs() {
        match (&*option, &*value) {
            ("trustServerCertificate", "true") => config.trust_cert(),
            ("trustServerCertificate", "false") => &mut config,
            ("serverCertificate", path) => config.trust_cert_ca(path),
            ("encrypt", "true") => &mut config,
            ("encrypt", "strict") => config.encryption(EncryptionLevel::Strict),
            // It could be a part of a password with characters that are not encoded.
            _ => return Err(invalid("an unknown option or value")),
        };
    }
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_are_read() {
        let config = parse("mssql://sa:p%40ss@db.example/feature?trustServerCertificate=true");
        assert_eq!(config.unwrap().datasource_string(), "tcp:db.example,1433");
        for (url, reason) in [
            ("mssql://sa:secret@db", "no name of a database"),
            ("mssql://sa:secret@db/feature?encrypt=false", "unknown option"),
            ("mssql://sa:secret@db:x/feature", "port"),
            ("mssql://sa:12/x?secret@db/feature", "unknown option"),
        ] {
            let error = parse(url).unwrap_err().to_string();
            assert!(error.contains(reason) && !error.contains("secret"), "{error}");
        }
    }
}
