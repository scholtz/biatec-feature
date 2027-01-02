# biatec-engine

The evaluation engine of [Biatec Feature](https://github.com/scholtz/biatec-feature): flag definitions in the [flagd format](https://flagd.dev/reference/flag-definitions/), evaluated as the edge evaluates them.

Applications use it through the OpenFeature provider [`biatec-feature-provider`](https://crates.io/crates/biatec-feature-provider). The crate does no input or output and reads no clock.

```rust
use biatec_engine::FlagSet;

let flags = FlagSet::load(r#"{"flags":{"on":{"state":"ENABLED","variants":{"on":true},"defaultVariant":"on"}}}"#)?;
let answer = flags.evaluate("on", &serde_json::json!({ "targetingKey": "user-1" }), 0)?;
assert_eq!(answer.variant, Some("on"));
# Ok::<(), Box<dyn std::error::Error>>(())
```
