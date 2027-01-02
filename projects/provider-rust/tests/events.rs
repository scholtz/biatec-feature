//! Delivery of exposures and tracked events (docs/PROVIDERS.md, section 8) against a fake edge
//! over HTTP.

mod common;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use biatec_feature_provider::{
    BiatecFeatureProvider, Collector, Exposure, HttpCollector, TrackingDetails,
};
use common::*;
use open_feature::{EvaluationContext, OpenFeature};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct Request {
    head: String,
    body: Value,
}

#[derive(Default)]
struct Server {
    requests: Mutex<Vec<Request>>,
    /// The statuses of the next answers; 202 when none is left.
    answers: Mutex<VecDeque<u16>>,
}

impl Server {
    async fn start() -> (Arc<Self>, String) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = Arc::new(Self::default());
        let shared = server.clone();
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let server = shared.clone();
                tokio::spawn(async move {
                    let mut data = Vec::new();
                    loop {
                        let end = data.windows(4).position(|w| w == b"\r\n\r\n");
                        if let Some(end) = end {
                            let head = String::from_utf8_lossy(&data[..end]).to_lowercase();
                            let length: usize = head
                                .lines()
                                .find_map(|l| l.strip_prefix("content-length: "))
                                .map_or(0, |l| l.parse().unwrap());
                            if data.len() >= end + 4 + length {
                                let body = serde_json::from_slice(&data[end + 4..end + 4 + length])
                                    .unwrap();
                                server.requests.lock().unwrap().push(Request { head, body });
                                let status =
                                    server.answers.lock().unwrap().pop_front().unwrap_or(202);
                                let answer =
                                    format!("HTTP/1.1 {status} X\r\ncontent-length: 0\r\n\r\n");
                                stream.write_all(answer.as_bytes()).await.unwrap();
                                data.drain(..end + 4 + length);
                                continue;
                            }
                        }
                        let mut buffer = [0; 65536];
                        match stream.read(&mut buffer).await {
                            Ok(0) | Err(_) => return,
                            Ok(read) => data.extend_from_slice(&buffer[..read]),
                        }
                    }
                });
            }
        });
        (server, url)
    }

    fn bodies(&self) -> Vec<Value> {
        self.requests.lock().unwrap().iter().map(|r| r.body.clone()).collect()
    }
}

fn exposure(flag: &str, key: &str, context: Value) -> Exposure {
    Exposure {
        flag: flag.into(),
        variant: "on".into(),
        targeting_key: key.into(),
        context: context.as_object().unwrap().clone(),
        experiment: None,
        measurement: None,
    }
}

const LATER: Duration = Duration::from_secs(3600);

#[tokio::test]
async fn sends_the_wire_format() {
    let (server, url) = Server::start().await;
    let events = HttpCollector::new(&url, " server-key\n", LATER);
    let context = json!({ "targetingKey": "user-1", "plan": "pro" });
    events.expose(exposure("checkout", "user-1", context.clone()));
    let fields = TrackingDetails::default()
        .with_value(49.9)
        .with_field("currency", "EUR")
        .with_field("items", 3);
    events.track("purchase", "user-1", &fields);
    events.track("visit", "user-1", &TrackingDetails::default());
    events.flush().await;
    events.flush().await;
    let requests = server.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].head.starts_with("post /v1/events http/1.1"));
    assert!(requests[0].head.contains("authorization: bearer server-key"));
    assert!(requests[0].head.contains("content-type: application/json"));
    assert_eq!(
        requests[0].body,
        json!({
            "exposures": [{ "flag": "checkout", "variant": "on", "targetingKey": "user-1", "context": context }],
            "metrics": [
                { "name": "purchase", "targetingKey": "user-1", "value": 49.9, "fields": { "currency": "EUR", "items": 3 } },
                { "name": "visit", "targetingKey": "user-1", "value": 1.0 }
            ]
        })
    );
}

#[tokio::test]
async fn reports_each_exposure_once_and_a_context_at_most_three_times() {
    let (server, url) = Server::start().await;
    let events = HttpCollector::new(&url, "k", LATER);
    for plan in [1, 1, 2, 3, 4, 5] {
        events.expose(exposure("f", "u", json!({ "plan": plan })));
    }
    let mut decided = exposure("g", "u", json!({ "plan": 1 }));
    decided.experiment = Some("e".into());
    events.expose(decided.clone());
    decided.context.insert("plan".into(), 2.into());
    events.expose(decided.clone());
    decided.experiment = Some("next".into());
    events.expose(decided);
    // Nothing without a variant or a unit, and nothing of a context that is too large.
    events.expose(exposure("h", "", json!({})));
    let mut none = exposure("h", "u", json!({}));
    none.variant = String::new();
    events.expose(none);
    events.expose(exposure("h", "u", json!({ "big": "x".repeat(9000) })));
    assert_eq!(events.dropped(), 1);
    events.close().await;
    let exposures = server.bodies()[0]["exposures"].as_array().unwrap().clone();
    assert_eq!(exposures.len(), 5);
    assert_eq!(exposures[3], json!({ "flag": "g", "variant": "on", "targetingKey": "u" }));
}

#[tokio::test]
async fn leaves_out_what_the_edge_would_refuse() {
    let (server, url) = Server::start().await;
    let events = HttpCollector::new(&url, "k", LATER);
    let details = |fields: Value| TrackingDetails {
        value: None,
        fields: fields.as_object().unwrap().clone(),
    };
    for (name, value) in [("", 1.0), ("a\0", 1.0), ("x", f64::NAN), ("x", 2e15)] {
        events.track(name, "u", &TrackingDetails::default().with_value(value));
    }
    events.track(&"n".repeat(101), "u", &TrackingDetails::default());
    events.track("x", "", &TrackingDetails::default());
    let many: Map<String, Value> = (0..21).map(|i| (i.to_string(), i.into())).collect();
    let beyond = [
        Value::Object(many),
        json!({ "n".repeat(101): 1 }),
        json!({ "a\0": 1 }),
        json!({ "a": "\0" }),
        json!({ "a": { "b\0": 1 } }),
        json!({ "a": [[[[[1]]]]] }),
        json!({ "a": { "b": { "c": { "d": { "e": { "f": 1 } } } } } }),
        json!({ "a": "x".repeat(2048) }),
    ];
    let count = beyond.len() as u64;
    for fields in beyond {
        events.track("beyond", "u", &details(fields));
    }
    assert_eq!(events.dropped_fields(), count);
    let within = json!({ "a": [[[[1]]]], "b": { "c": { "d": { "e": 1 } } }, "n": null, "t": true });
    events.track("within", "u", &details(within.clone()));
    events.close().await;
    let metrics = server.bodies()[0]["metrics"].as_array().unwrap().clone();
    assert_eq!(metrics.len(), count as usize + 1);
    assert!(metrics[..count as usize].iter().all(|m| m.get("fields").is_none()));
    assert_eq!(metrics.last().unwrap()["fields"], within);
}

#[tokio::test]
async fn keeps_events_after_429_and_5xx_and_drops_them_otherwise() {
    let (server, url) = Server::start().await;
    server.answers.lock().unwrap().extend([429, 503, 400]);
    let events = HttpCollector::new(&url, "k", LATER);
    events.expose(exposure("f", "u", json!({})));
    events.track("m", "u", &TrackingDetails::default());
    for _ in 0..4 {
        events.flush().await;
    }
    let bodies = server.bodies();
    assert_eq!(bodies.len(), 3);
    assert!(bodies.iter().all(|body| body == &bodies[0]));

    // Nobody listens.
    let events = HttpCollector::new("http://127.0.0.1:1", "k", LATER);
    events.track("m", "u", &TrackingDetails::default());
    events.close().await;
    // A key that no header can hold.
    let events = HttpCollector::new(&url, "a\nb", LATER);
    events.track("m", "u", &TrackingDetails::default());
    events.flush().await;
    assert_eq!(server.bodies().len(), 3);
}

#[tokio::test]
async fn keeps_the_limits_of_a_request_and_the_order_of_metrics() {
    let (server, url) = Server::start().await;
    let events = HttpCollector::new(&url, "k", LATER);
    for i in 0..60 {
        events.expose(exposure("f", &format!("u{i}"), json!({})));
    }
    events.track("after", "u", &TrackingDetails::default());
    events.flush().await;
    let bodies = server.bodies();
    // At most 50 events with a context, and the metric not before the exposures of before it.
    assert_eq!(bodies.len(), 2);
    assert_eq!(bodies[0]["exposures"].as_array().unwrap().len(), 50);
    assert_eq!(bodies[0]["metrics"].as_array().unwrap().len(), 0);
    assert_eq!(bodies[1]["metrics"].as_array().unwrap().len(), 1);

    let fields = TrackingDetails::default().with_field("a", "x".repeat(2000));
    for _ in 0..1100 {
        events.track("m", "u", &fields);
    }
    events.flush().await;
    let bodies = server.bodies()[2..].to_vec();
    assert!(bodies.iter().all(|b| b.to_string().len() <= 200_000));
    assert_eq!(bodies.iter().map(|b| b["metrics"].as_array().unwrap().len()).sum::<usize>(), 1100);

    for i in 0..2500 {
        events.track("m", &i.to_string(), &TrackingDetails::default());
    }
    let before = server.bodies().len();
    events.flush().await;
    let sizes: Vec<usize> =
        server.bodies()[before..].iter().map(|b| b["metrics"].as_array().unwrap().len()).collect();
    assert_eq!(sizes, [1000, 1000, 500]);
}

#[tokio::test]
async fn an_application_delivers_by_itself_and_on_shutdown() {
    let (server, url) = Server::start().await;
    let edge = Edge::start(Some(json!({ "in": { "state": "ENABLED", "variants": { "v": true },
        "defaultVariant": "v", "metadata": { "biatecExposure": true } } })))
    .await;
    let mut options = edge.options();
    options.url = Some(url);
    options.flush_interval = Duration::from_millis(50);
    let provider = BiatecFeatureProvider::new(options).unwrap();
    provider.start().await.unwrap();
    let mut api = OpenFeature::default();
    api.set_provider(provider.clone()).await;
    let context = EvaluationContext::default().with_targeting_key("user-1");
    api.create_client().get_bool_value("in", Some(&context), None).await.unwrap();
    until(|| server.bodies().len() == 1).await;
    assert_eq!(server.bodies()[0]["exposures"][0]["flag"], "in");
    provider.track("purchase", &context, None);
    provider.shutdown().await;
    assert_eq!(server.bodies()[1]["metrics"][0]["name"], "purchase");
}

/// An event that the edge cannot take costs no more than its request.
#[tokio::test]
async fn delivery_goes_on_after_an_odd_event() {
    let (server, url) = Server::start().await;
    server.answers.lock().unwrap().push_back(413);
    let events = HttpCollector::new(&url, "k", Duration::from_millis(20));
    let odd = "\0\n\u{2028}\u{ffff}".repeat(60_000);
    events.track("m", &odd, &TrackingDetails::default());
    until(|| server.bodies().len() == 1).await;
    events.expose(Exposure { variant: "a\0".into(), ..exposure("f", "u", json!({})) });
    events.track("next", &odd[..8], &TrackingDetails::default());
    until(|| server.bodies().len() == 2).await;
    let body = &server.bodies()[1];
    assert_eq!(body["metrics"][0]["name"], "next");
    assert!(body["exposures"].as_array().unwrap().is_empty());
    events.close().await;
}

#[tokio::test]
async fn an_exposure_without_room_is_recorded_later() {
    let (server, url) = Server::start().await;
    let events = HttpCollector::new(&url, "k", LATER);
    let decided =
        |key: &str| Exposure { experiment: Some("e".into()), ..exposure("f", key, json!({})) };
    for i in 0..10_000 {
        events.expose(decided(&i.to_string()));
    }
    events.expose(decided("late"));
    events.flush().await;
    let sent = server.bodies().len();
    assert!(!server.bodies().iter().any(|body| body.to_string().contains("late")));
    events.expose(decided("late"));
    events.flush().await;
    assert_eq!(server.bodies()[sent]["exposures"][0]["targetingKey"], "late");
}
