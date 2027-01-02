//! Against the real edge, which `tests/real-edge.sh` starts: ignored without it.

use std::time::Duration;

use biatec_feature_provider::{BiatecFeatureProvider, Options, ProviderState, TrackingDetails};
use open_feature::{EvaluationContext, EvaluationReason, OpenFeature};

#[tokio::test]
#[ignore = "needs a running edge, see tests/real-edge.sh"]
async fn evaluates_the_flags_of_a_real_edge() {
    let variable = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
    let mut options = Options::new(variable("BIATEC_EDGE_ADDRESS"), variable("BIATEC_EDGE_KEY"));
    options.url = Some(variable("BIATEC_EDGE_URL"));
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
    provider.shutdown().await;

    let mut refused = Options::new(variable("BIATEC_EDGE_ADDRESS"), "not-a-key");
    refused.connect_timeout = Duration::from_secs(20);
    let refused = BiatecFeatureProvider::new(refused).unwrap();
    assert!(refused.start().await.unwrap_err().message.contains("refuses"));
    assert_eq!(refused.state(), ProviderState::Error);
    refused.shutdown().await;
}
