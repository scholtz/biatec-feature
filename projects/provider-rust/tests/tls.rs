//! TLS with the certificates of the system. The system store is read from `SSL_CERT_FILE` when
//! it is set, so the test runs itself again with a certificate of its own there.

mod common;

use std::process::Command;

use biatec_feature_provider::{BiatecFeatureProvider, Tls};
use common::*;
use tonic::transport::Identity;

const CHILD: &str = "BIATEC_TLS_TEST_DIRECTORY";

#[test]
fn trusts_the_certificates_of_the_system() {
    if let Ok(directory) = std::env::var(CHILD) {
        let read = |name: &str| std::fs::read(format!("{directory}/{name}")).unwrap();
        let identity = Identity::from_pem(read("cert.pem"), read("key.pem"));
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let edge = Edge::serving(Some(flags()), Some(identity)).await;
            let mut options = edge.options();
            options.address = options.address.replace("127.0.0.1", "localhost");
            options.tls = Some(Tls::System);
            let provider = BiatecFeatureProvider::new(options).unwrap();
            provider.start().await.unwrap();
            provider.shutdown().await;
        });
        return;
    }
    let directory = format!("{}/tls", env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&directory).unwrap();
    let made = rcgen::generate_simple_self_signed(["localhost".to_owned()]).unwrap();
    std::fs::write(format!("{directory}/cert.pem"), made.cert.pem()).unwrap();
    std::fs::write(format!("{directory}/key.pem"), made.signing_key.serialize_pem()).unwrap();
    let status = Command::new(std::env::current_exe().unwrap())
        .env(CHILD, &directory)
        .env("SSL_CERT_FILE", format!("{directory}/cert.pem"))
        .env_remove("SSL_CERT_DIR")
        .status()
        .unwrap();
    assert!(status.success());
}
