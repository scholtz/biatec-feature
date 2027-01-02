//! The directory of `LDAP_URL` against a small server of the test, which speaks as much of
//! LDAP as the control plane does, and notes what it was asked.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use biatec_control_plane::auth::directory::{Connection, Directory, Entry};
use biatec_control_plane::auth::ldap::Ldap;
use biatec_control_plane::config::LdapConfig;
use biatec_control_plane::error::{Error, Result};
use biatec_control_plane::tls_provider;
use ring::signature::{Ed25519KeyPair, KeyPair};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};

const SERVICE: &str = "CN=Service,DC=test";
const SERVICE_PASSWORD: &str = "service-password";
const START_TLS: &str = "1.3.6.1.4.1.1466.20037";

#[derive(Debug, Clone, PartialEq)]
enum Asked {
    Bind { dn: String, password: String },
    Search { base: String, scope: u8, filter: String, attributes: Vec<String> },
    StartTls,
    Unbind,
}

/// One part of the answer to a search.
#[derive(Clone)]
enum Found {
    Entry(&'static str, Vec<(&'static str, Vec<u8>)>),
    /// A hint to ask another server, as Active Directory gives them.
    Reference(&'static str),
}

/// What the server answers.
#[derive(Clone, Default)]
struct Behaviour {
    /// The result of the bind of anybody but the service account, and of that.
    user_bind: u8,
    service_bind: u8,
    found: Vec<Found>,
    search_result: u8,
    refuse_start_tls: bool,
    /// Speaks TLS from the start, or after StartTLS.
    tls: Option<Arc<ServerConfig>>,
    starts_with_tls: bool,
}

// The part of BER that LDAP needs.

fn tlv(tag: u8, value: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    match value.len() {
        short @ 0..128 => out.push(short as u8),
        // DER wants the length in as few bytes as it takes.
        long @ 128..256 => out.extend_from_slice(&[0x81, long as u8]),
        long => {
            out.push(0x82);
            out.extend_from_slice(&u16::try_from(long).unwrap().to_be_bytes());
        }
    }
    out.extend_from_slice(value);
    out
}

fn all(tag: u8, parts: &[Vec<u8>]) -> Vec<u8> {
    tlv(tag, &parts.concat())
}

fn octets(value: &[u8]) -> Vec<u8> {
    tlv(0x04, value)
}

/// The tag, the value and what follows.
fn element(bytes: &[u8]) -> (u8, &[u8], &[u8]) {
    let (tag, first) = (bytes[0], usize::from(bytes[1]));
    let (length, start) = match first < 128 {
        true => (first, 2),
        false => {
            let count = first - 128;
            let length = bytes[2..2 + count].iter().fold(0, |n, b| (n << 8) | usize::from(*b));
            (length, 2 + count)
        }
    };
    (tag, &bytes[start..start + length], &bytes[start + length..])
}

fn elements(mut bytes: &[u8]) -> Vec<(u8, &[u8])> {
    let mut found = Vec::new();
    while !bytes.is_empty() {
        let (tag, value, rest) = element(bytes);
        found.push((tag, value));
        bytes = rest;
    }
    found
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// As written in a configuration, but with the values as they arrived, not escaped: what a
/// caller typed must stay one value.
fn filter(tag: u8, value: &[u8]) -> String {
    let parts = || elements(value);
    let joined = || parts().into_iter().map(|(t, v)| filter(t, v)).collect::<String>();
    match tag {
        0xa0 => format!("(&{})", joined()),
        0xa1 => format!("(|{})", joined()),
        0xa2 => format!("(!{})", joined()),
        0xa3 => format!("({}={{{}}})", text(parts()[0].1), text(parts()[1].1)),
        0x87 => format!("({}=*)", text(value)),
        other => format!("(unexpected {other:#x})"),
    }
}

fn message(id: &[u8], operation: Vec<u8>) -> Vec<u8> {
    all(0x30, &[tlv(0x02, id), operation])
}

fn result(tag: u8, code: u8) -> Vec<u8> {
    all(tag, &[tlv(0x0a, &[code]), octets(b""), octets(b"from the test")])
}

fn receive(stream: &mut impl Read) -> Option<Vec<u8>> {
    let mut message = vec![0; 2];
    stream.read_exact(&mut message).ok()?;
    let mut length = usize::from(message[1]);
    if length >= 128 {
        let mut more = vec![0; length - 128];
        stream.read_exact(&mut more).ok()?;
        length = more.iter().fold(0, |n, b| (n << 8) | usize::from(*b));
        message.extend(more);
    }
    let start = message.len();
    message.resize(start + length, 0);
    stream.read_exact(&mut message[start..]).ok()?;
    Some(message)
}

/// Answers until the caller leaves. True when StartTLS was agreed, so that TLS follows.
fn answer(
    stream: &mut (impl Read + Write),
    behaviour: &Behaviour,
    asked: &Mutex<Vec<Asked>>,
) -> bool {
    while let Some(bytes) = receive(stream) {
        let parts = elements(element(&bytes).1);
        let (id, (operation, body)) = (parts[0].1, parts[1]);
        let note = |request| asked.lock().unwrap().push(request);
        let mut answers = Vec::new();
        match operation {
            0x60 => {
                let fields = elements(body);
                let (dn, password) = (text(fields[1].1), text(fields[2].1));
                let code = match dn == SERVICE {
                    true if password == SERVICE_PASSWORD => behaviour.service_bind,
                    true => 49,
                    false => behaviour.user_bind,
                };
                note(Asked::Bind { dn, password });
                answers.push(message(id, result(0x61, code)));
            }
            0x63 => {
                let fields = elements(body);
                note(Asked::Search {
                    base: text(fields[0].1),
                    scope: fields[1].1[0],
                    filter: filter(fields[6].0, fields[6].1),
                    attributes: elements(fields[7].1).iter().map(|(_, a)| text(a)).collect(),
                });
                for found in &behaviour.found {
                    let item = match found {
                        Found::Entry(dn, attributes) => {
                            let attributes: Vec<_> = attributes
                                .iter()
                                .map(|(name, value)| {
                                    let values = tlv(0x31, &octets(value));
                                    all(0x30, &[octets(name.as_bytes()), values])
                                })
                                .collect();
                            all(0x64, &[octets(dn.as_bytes()), all(0x30, &attributes)])
                        }
                        Found::Reference(url) => tlv(0x73, &octets(url.as_bytes())),
                    };
                    answers.push(message(id, item));
                }
                answers.push(message(id, result(0x65, behaviour.search_result)));
            }
            0x77 => {
                assert_eq!(text(elements(body)[0].1), START_TLS);
                note(Asked::StartTls);
                let code = if behaviour.refuse_start_tls { 2 } else { 0 };
                stream.write_all(&message(id, result(0x78, code))).unwrap();
                if code == 0 {
                    return true;
                }
                continue;
            }
            0x42 => {
                note(Asked::Unbind);
                return false;
            }
            other => panic!("unexpected operation {other:#x}"),
        }
        if stream.write_all(&answers.concat()).is_err() {
            break;
        }
    }
    false
}

struct Server {
    address: std::net::SocketAddr,
    asked: Arc<Mutex<Vec<Asked>>>,
}

impl Server {
    fn start(behaviour: Behaviour) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let noted = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let (behaviour, noted) = (behaviour.clone(), noted.clone());
                std::thread::spawn(move || serve(stream.unwrap(), &behaviour, &noted));
            }
        });
        Self { address, asked }
    }

    fn config(&self) -> LdapConfig {
        LdapConfig {
            url: format!("ldap://{}", self.address),
            starttls: false,
            ca: None,
            bind_dn: SERVICE.into(),
            bind_password: SERVICE_PASSWORD.into(),
            base_dn: "OU=People,DC=test".into(),
            user_filter: "(&(objectClass=user)(sAMAccountName={username}))".into(),
            group_filter: "(member={dn})".into(),
            group_attribute: "cn".into(),
        }
    }

    fn asked(&self) -> Vec<Asked> {
        self.asked.lock().unwrap().clone()
    }

    /// The last request may still be on its way.
    async fn waits_for(&self, wanted: &Asked) {
        for _ in 0..500 {
            if self.asked().contains(wanted) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("never asked {wanted:?}: {:?}", self.asked());
    }
}

fn serve(mut stream: TcpStream, behaviour: &Behaviour, asked: &Mutex<Vec<Asked>>) {
    let upgrade = behaviour.starts_with_tls || answer(&mut stream, behaviour, asked);
    if upgrade && let Some(config) = &behaviour.tls {
        let connection = ServerConnection::new(config.clone()).unwrap();
        answer(&mut StreamOwned::new(connection, stream), behaviour, asked);
    }
}

// A certificate for 127.0.0.1 that is made anew for each test, so that no key is kept.

fn name() -> Vec<u8> {
    let common = all(0x30, &[tlv(0x06, &[0x55, 0x04, 0x03]), tlv(0x0c, b"directory")]);
    tlv(0x30, &tlv(0x31, &common))
}

/// The certificate as PEM, and a server that has it.
fn certificate() -> (Vec<u8>, Arc<ServerConfig>) {
    let random = ring::rand::SystemRandom::new();
    let key = Ed25519KeyPair::generate_pkcs8(&random).unwrap();
    let pair = Ed25519KeyPair::from_pkcs8(key.as_ref()).unwrap();
    let ed25519 = || tlv(0x30, &tlv(0x06, &[0x2b, 0x65, 0x70]));
    let bits = |value: &[u8]| tlv(0x03, &[&[0], value].concat());
    let address = tlv(0x30, &tlv(0x87, &[127, 0, 0, 1]));
    let names = all(0x30, &[tlv(0x06, &[0x55, 0x1d, 0x11]), octets(&address)]);
    let valid = all(0x30, &[tlv(0x17, b"200101000000Z"), tlv(0x17, b"490101000000Z")]);
    let signed = all(
        0x30,
        &[
            tlv(0xa0, &tlv(0x02, &[2])),
            tlv(0x02, &[1]),
            ed25519(),
            name(),
            valid,
            name(),
            all(0x30, &[ed25519(), bits(pair.public_key().as_ref())]),
            tlv(0xa3, &tlv(0x30, &names)),
        ],
    );
    let signature = bits(pair.sign(&signed).as_ref());
    let der = all(0x30, &[signed, ed25519(), signature]);
    let pem = format!(
        "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
        STANDARD.encode(&der)
    );
    let server = ServerConfig::builder_with_provider(Arc::new(tls_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(der)],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.as_ref().to_vec())),
        )
        .unwrap();
    (pem.into_bytes(), Arc::new(server))
}

/// A server that does not answer must fail the test, not the whole run.
async fn soon<T>(work: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(30), work).await.expect("no answer")
}

async fn connect(config: LdapConfig) -> Result<Box<dyn Connection>> {
    soon(Ldap::new(config).connect()).await
}

fn unavailable<T>(result: Result<T>) -> String {
    match result {
        Err(Error::Unavailable(reason)) => reason,
        Err(other) => panic!("{other:?}"),
        Ok(_) => panic!("it worked"),
    }
}

fn service() -> Asked {
    Asked::Bind { dn: SERVICE.into(), password: SERVICE_PASSWORD.into() }
}

fn alice() -> Found {
    let attributes = vec![
        ("sAMAccountName", b"alice".to_vec()),
        ("uid", b"other".to_vec()),
        ("displayName", b"Alice A.".to_vec()),
        ("cn", b"Alice".to_vec()),
        // No text.
        ("objectGUID", vec![0xff, 0x00, 0x10, 0xfe]),
    ];
    Found::Entry("CN=Alice,OU=People,DC=test", attributes)
}

fn person(id: &str) -> Entry {
    Entry { id: id.into(), unique: vec![], name: None, display_name: None }
}

#[tokio::test]
async fn a_person_is_searched_by_the_service_and_checked_as_themselves() {
    let reference = Found::Reference("ldap://elsewhere.test/DC=other");
    let server = Server::start(Behaviour { found: vec![reference, alice()], ..Default::default() });
    let mut directory = connect(server.config()).await.unwrap();

    // The reference is no second person.
    let entry = soon(directory.find("alice")).await.unwrap().expect("alice");
    assert_eq!(entry.id, "CN=Alice,OU=People,DC=test");
    assert_eq!(entry.name.as_deref(), Some("alice"));
    assert_eq!(entry.display_name.as_deref(), Some("Alice A."));
    assert_eq!(entry.unique, ["ff0010fe"]);
    assert!(soon(directory.accepts(&entry, "secret")).await.unwrap());
    soon(directory.close()).await;
    server.waits_for(&Asked::Unbind).await;

    let asked = server.asked();
    assert_eq!(asked[0], service(), "the search is not anonymous");
    let Asked::Search { base, scope, filter, attributes } = &asked[1] else { panic!("{asked:?}") };
    assert_eq!((base.as_str(), *scope), ("OU=People,DC=test", 2), "the whole tree under the base");
    assert_eq!(filter, "(&(objectClass={user})(sAMAccountName={alice}))");
    for wanted in ["sAMAccountName", "uid", "objectGUID", "entryUUID", "createTimestamp"] {
        assert!(attributes.iter().any(|a| a == wanted), "{wanted}: {attributes:?}");
    }
    let bind = Asked::Bind { dn: entry.id.clone(), password: "secret".into() };
    assert_eq!(asked[2..], [bind, Asked::Unbind]);
}

/// OpenLDAP and the like have other names for the same.
#[tokio::test]
async fn the_names_of_other_directories_are_understood() {
    let attributes =
        vec![("uid", b"eva".to_vec()), ("cn", b"Eva E.".to_vec()), ("entryUUID", b"0b2f".to_vec())];
    let found = vec![Found::Entry("uid=eva,dc=test", attributes)];
    let server = Server::start(Behaviour { found, ..Default::default() });
    let mut directory = connect(server.config()).await.unwrap();
    let entry = soon(directory.find("eva")).await.unwrap().expect("eva");
    assert_eq!(entry.name.as_deref(), Some("eva"));
    assert_eq!(entry.display_name.as_deref(), Some("Eva E."));
    assert_eq!(entry.unique, ["0b2f"]);
}

#[tokio::test]
async fn no_entry_or_several_of_them_are_nobody() {
    let two = vec![alice(), Found::Entry("CN=Alice 2", vec![])];
    for found in [vec![], vec![Found::Reference("ldap://elsewhere.test/")], two] {
        let server = Server::start(Behaviour { found, ..Default::default() });
        let mut directory = connect(server.config()).await.unwrap();
        assert!(soon(directory.find("alice")).await.unwrap().is_none());
    }
}

/// What a caller types, and what the directory calls an entry, cannot change a search.
#[tokio::test]
async fn names_are_escaped_in_filters() {
    let server = Server::start(Behaviour::default());
    let mut directory = connect(server.config()).await.unwrap();
    soon(directory.find("*)(objectClass=*")).await.unwrap();
    let dn = r"CN=Smith\, Anna (IT)*,DC=test";
    soon(directory.groups(&person(dn))).await.unwrap();
    let filters: Vec<String> = server
        .asked()
        .into_iter()
        .filter_map(|asked| match asked {
            Asked::Search { filter, .. } => Some(filter),
            _ => None,
        })
        .collect();
    assert_eq!(
        filters,
        [
            "(&(objectClass={user})(sAMAccountName={*)(objectClass=*}))".to_owned(),
            format!("(member={{{dn}}})"),
        ]
    );
}

#[tokio::test]
async fn groups_are_those_with_the_configured_attribute() {
    let found = vec![
        Found::Entry("CN=Staff", vec![("cn", b"Staff".to_vec())]),
        Found::Reference("ldap://elsewhere.test/"),
        Found::Entry("CN=Nameless", vec![("description", b"no name".to_vec())]),
        // The server may write the name of an attribute in another way.
        Found::Entry("CN=Admins", vec![("CN", b"Admins".to_vec())]),
    ];
    let server = Server::start(Behaviour { found, ..Default::default() });
    let mut directory = connect(server.config()).await.unwrap();
    let entry = person("CN=Alice");
    // The password of the person was checked just before.
    assert!(soon(directory.accepts(&entry, "secret")).await.unwrap());
    assert_eq!(soon(directory.groups(&entry)).await.unwrap(), ["Staff", "Admins"]);
    let asked = server.asked();
    assert_eq!(asked[1], service(), "not searched with the rights of the person");
    let Asked::Search { filter, attributes, .. } = &asked[2] else { panic!("{asked:?}") };
    assert_eq!(
        (filter.as_str(), attributes.as_slice()),
        ("(member={CN=Alice})", &["cn".into()][..])
    );
}

/// LDAP takes a bind without a password for anonymous, and lets it succeed.
#[tokio::test]
async fn an_empty_password_is_not_even_sent() {
    let server = Server::start(Behaviour::default());
    let mut directory = connect(server.config()).await.unwrap();
    assert!(!soon(directory.accepts(&person("CN=Alice"), "")).await.unwrap());
    soon(directory.close()).await;
    server.waits_for(&Asked::Unbind).await;
    assert_eq!(server.asked(), [Asked::Unbind]);
}

#[tokio::test]
async fn only_some_answers_mean_a_wrong_password() {
    let decides = |code| async move {
        let server = Server::start(Behaviour { user_bind: code, ..Default::default() });
        let mut directory = connect(server.config()).await.unwrap();
        soon(directory.accepts(&person("CN=Alice"), "secret")).await
    };
    assert!(decides(0).await.unwrap());
    // Wrong password, and what some directories say of locked and expired accounts.
    for code in [49, 19, 53] {
        assert!(!decides(code).await.unwrap(), "{code}");
    }
    // Busy, unavailable and other: the directory did not decide.
    for code in [51, 52, 80] {
        let reason = unavailable(decides(code).await);
        assert!(reason.starts_with("LDAP: ") && !reason.contains("secret"), "{reason}");
    }
}

#[tokio::test]
async fn a_search_that_fails_is_not_an_empty_one() {
    // The service account is refused, or the search is: no base, or too many results.
    let refused = Behaviour { service_bind: 49, ..Default::default() };
    let no_base = Behaviour { search_result: 32, ..Default::default() };
    let too_many = Behaviour { search_result: 4, found: vec![alice()], ..Default::default() };
    for behaviour in [refused, no_base, too_many] {
        let server = Server::start(behaviour.clone());
        let mut directory = connect(server.config()).await.unwrap();
        unavailable(soon(directory.find("alice")).await);
        unavailable(soon(directory.groups(&person("CN=Alice"))).await);
        let searched = server.asked().iter().any(|a| matches!(a, Asked::Search { .. }));
        assert_eq!(searched, behaviour.service_bind == 0, "no search without the service");
    }
}

#[tokio::test]
async fn a_directory_that_cannot_be_reached_is_unavailable() {
    let closed = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap()
    };
    let mut config = Server::start(Behaviour::default()).config();
    config.url = format!("ldap://{closed}");
    unavailable(connect(config.clone()).await);
    config.url = "not an address".into();
    unavailable(connect(config).await);
}

#[tokio::test]
async fn ldaps_trusts_the_configured_authority_only() {
    let (pem, tls) = certificate();
    let behaviour = Behaviour { tls: Some(tls), starts_with_tls: true, ..Default::default() };
    let server = Server::start(behaviour);
    let mut config = server.config();
    config.url = format!("ldaps://{}", server.address);

    // Nobody that the system knows has signed it, and another authority is not it.
    unavailable(connect(config.clone()).await);
    config.ca = Some(certificate().0);
    unavailable(connect(config.clone()).await);
    assert_eq!(server.asked(), [], "the password of the service stays here");

    config.ca = Some(pem);
    let mut directory = connect(config).await.unwrap();
    assert!(soon(directory.find("alice")).await.unwrap().is_none());
    assert_eq!(server.asked()[0], service());
}

#[tokio::test]
async fn a_broken_certificate_file_is_reported() {
    let server = Server::start(Behaviour::default());
    for pem in [
        "-----BEGIN CERTIFICATE-----\n!!!\n-----END CERTIFICATE-----\n",
        "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n",
    ] {
        let config = LdapConfig { ca: Some(pem.into()), ..server.config() };
        assert!(unavailable(connect(config).await).starts_with("LDAP: "), "{pem}");
    }
}

#[tokio::test]
async fn start_tls_comes_before_any_password() {
    let (pem, tls) = certificate();
    let server = Server::start(Behaviour { tls: Some(tls), ..Default::default() });
    let config = LdapConfig { starttls: true, ca: Some(pem), ..server.config() };
    let mut directory = connect(config).await.unwrap();
    assert!(soon(directory.find("alice")).await.unwrap().is_none());
    assert_eq!(server.asked()[..2], [Asked::StartTls, service()]);
}

/// Without TLS the control plane does not go on, also when the server would.
#[tokio::test]
async fn a_server_that_refuses_start_tls_gets_no_password() {
    let server = Server::start(Behaviour { refuse_start_tls: true, ..Default::default() });
    let config = LdapConfig { starttls: true, ..server.config() };
    unavailable(connect(config).await);
    assert_eq!(server.asked(), [Asked::StartTls]);
}
