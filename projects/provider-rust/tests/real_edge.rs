//! Against the real edge, which `tests/real-edge.sh` starts: ignored without it.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use biatec_feature_provider::{BiatecFeatureProvider, Options, ProviderState, TrackingDetails};
use open_feature::{EvaluationContext, EvaluationReason, OpenFeature};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Passes requests on to the edge and keeps the first line of each answer, because the provider
/// says nothing about the delivery of events.
async fn recording_proxy(url: &str) -> (String, Arc<Mutex<Vec<String>>>) {
    let upstream = url.strip_prefix("http://").expect("an http URL").to_owned();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let answers = Arc::new(Mutex::new(Vec::new()));
    let kept = answers.clone();
    tokio::spawn(async move {
        while let Ok((application, _)) = listener.accept().await {
            let edge = TcpStream::connect(&upstream).await.unwrap();
            let kept = kept.clone();
            tokio::spawn(async move {
                let (mut from_application, mut to_application) = application.into_split();
                let (mut from_edge, mut to_edge) = edge.into_split();
                tokio::spawn(async move {
                    let _ = tokio::io::copy(&mut from_application, &mut to_edge).await;
                });
                let mut buffer = [0; 4096];
                while let Ok(read @ 1..) = from_edge.read(&mut buffer).await {
                    let text = String::from_utf8_lossy(&buffer[..read]);
                    if text.starts_with("HTTP/") {
                        kept.lock().unwrap().push(text.lines().next().unwrap().to_owned());
                    }
                    if to_application.write_all(&buffer[..read]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    (address, answers)
}

#[tokio::test]
#[ignore = "needs a running edge, see tests/real-edge.sh"]
async fn evaluates_the_flags_of_a_real_edge() {
    let variable = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
    let mut options = Options::new(variable("BIATEC_EDGE_ADDRESS"), variable("BIATEC_EDGE_KEY"));
    let (url, answers) = recording_proxy(&variable("BIATEC_EDGE_URL")).await;
    options.url = Some(url);
    options.connect_timeout = Duration::from_secs(20);
    let provider = BiatecFeatureProvider::new(options).unwrap();
    provider.start().await.unwrap();
    assert_eq!(provider.state(), ProviderState::Ready);
    let mut api = OpenFeature::default();
    api.set_provider(provider.clone()).await;
    let context = EvaluationContext::default().with_targeting_key("user-1");
    let details =
        api.create_client().get_bool_details("smoke", Some(&context), None).await.unwrap();
    assert_eq!((details.value, details.reason), (true, Some(EvaluationReason::Static)));
    provider.track("purchase", &context, Some(&TrackingDetails::default().with_value(2.5)));
    // Shutdown delivers what is left.
    provider.shutdown().await;
    assert_eq!(*answers.lock().unwrap(), ["HTTP/1.1 202 Accepted"]);

    let mut refused = Options::new(variable("BIATEC_EDGE_ADDRESS"), "not-a-key");
    refused.connect_timeout = Duration::from_secs(20);
    let refused = BiatecFeatureProvider::new(refused).unwrap();
    assert!(refused.start().await.unwrap_err().message.contains("refuses"));
    assert_eq!(refused.state(), ProviderState::Error);
    refused.shutdown().await;
}
