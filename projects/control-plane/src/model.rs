//! Types of the management API.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::de::Error;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// Split weights are thousandths of a percent and add up to this.
pub const FULL_WEIGHT: u32 = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlagType {
    Boolean,
    String,
    Number,
    Object,
}

impl FlagType {
    pub fn accepts(self, value: &Value) -> bool {
        match self {
            Self::Boolean => value.is_boolean(),
            Self::String => value.is_string(),
            Self::Number => value.is_number(),
            Self::Object => value.is_object(),
        }
    }

    pub fn of(value: &Value) -> Option<Self> {
        [Self::Boolean, Self::String, Self::Number, Self::Object]
            .into_iter()
            .find(|t| t.accepts(value))
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlagKind {
    #[default]
    Release,
    Experiment,
    Ops,
    Permission,
}

/// Behaviour of a flag in one environment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FlagConfig {
    pub enabled: bool,
    /// Served while disabled. Without it applications use their own default.
    #[serde(default)]
    pub off_variant: Option<String>,
    /// Checked in order, the first match decides.
    #[serde(default)]
    pub rules: Vec<Rule>,
    /// Served when no rule matches.
    pub fallthrough: Serve,
    /// JsonLogic in flagd format. Replaces `rules` when set.
    #[serde(default)]
    pub custom: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    #[serde(default)]
    pub name: String,
    #[serde(flatten)]
    pub when: Matcher,
    pub serve: Serve,
}

/// Conditions of a rule or segment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Matcher {
    #[serde(default, rename = "match")]
    pub mode: MatchMode,
    pub conditions: Vec<Condition>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MatchMode {
    #[default]
    All,
    Any,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    /// Name in the evaluation context, `a.b` for nested values. Not used by
    /// segment operators.
    #[serde(default)]
    pub attribute: String,
    pub operator: Operator,
    /// The condition holds if it holds for any value. Negative operators hold
    /// if the positive one does not. Values are used as written: `5` is not `5.0`, and
    /// versions and parts of a text are sent as text, such as `"2.0"`.
    #[serde(default)]
    pub values: Vec<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Operator {
    OneOf,
    NotOneOf,
    Contains,
    NotContains,
    StartsWith,
    EndsWith,
    GreaterThan,
    GreaterOrEqual,
    LessThan,
    LessOrEqual,
    SemverEqual,
    SemverGreater,
    SemverGreaterOrEqual,
    SemverLess,
    SemverLessOrEqual,
    /// Points in time, as ISO 8601 text: `2027-01-31` or `2027-01-31T12:00:00Z`.
    Before,
    /// At this time or later.
    After,
    Exists,
    NotExists,
    InSegment,
    NotInSegment,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(untagged)]
#[schemars(deny_unknown_fields)]
pub enum Serve {
    Split {
        split: Vec<Weighted>,
        /// Attribute that is kept together, by default the targeting key.
        #[serde(default)]
        bucket_by: Option<String>,
    },
    #[schemars(extend("required" = ["variant"]))]
    Variant {
        /// `null` lets applications use their own default.
        variant: Option<String>,
    },
}

/// Not derived: that would read everything else, such as a split with a mistake, as a variant
/// that is `null`, and applications would silently use their own defaults.
impl<'de> Deserialize<'de> for Serve {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            #[serde(default, deserialize_with = "present")]
            variant: Option<Option<String>>,
            split: Option<Vec<Weighted>>,
            bucket_by: Option<String>,
        }
        fn present<'de, D: Deserializer<'de>>(
            value: D,
        ) -> Result<Option<Option<String>>, D::Error> {
            Deserialize::deserialize(value).map(Some)
        }
        match Fields::deserialize(deserializer)? {
            Fields { variant: None | Some(None), split: Some(split), bucket_by } => {
                // Without a name it would be the whole context, which differs in every request.
                Ok(Self::Split {
                    split,
                    bucket_by: bucket_by.filter(|name| !name.trim().is_empty()),
                })
            }
            Fields { variant: Some(variant), split: None, bucket_by: None } => {
                Ok(Self::Variant { variant })
            }
            _ => Err(D::Error::custom("exactly one of `variant` and `split` is needed")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Weighted {
    pub variant: String,
    /// Thousandths of a percent. All weights add up to 100000.
    pub weight: u32,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewFlag {
    pub key: String,
    #[serde(rename = "type")]
    pub flag_type: FlagType,
    #[serde(default)]
    pub kind: FlagKind,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub owner: String,
    #[serde(default)]
    pub tags: Vec<String>,
    /// Optional for boolean flags, which get `on` and `off`.
    /// Numbers are served as written: `10` is an integer, `10.0` is not.
    #[serde(default)]
    pub variants: BTreeMap<String, Value>,
    /// Text, numbers and booleans that applications receive with the value.
    #[serde(default)]
    pub metadata: BTreeMap<String, Value>,
    #[serde(default)]
    pub client_visible: bool,
}

/// Omitted fields stay unchanged. Lists and maps replace the existing ones completely.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FlagUpdate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<FlagKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    /// Numbers are served as written: `10` is an integer, `10.0` is not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variants: Option<BTreeMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<BTreeMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_visible: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Segment {
    pub key: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub rule: Matcher,
}

/// A mutation that can alter evaluation results. Direct edits and approved
/// change requests both execute this.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Change {
    FlagConfig {
        flag: String,
        environment: String,
        config: FlagConfig,
        /// Version the edit is based on. A mismatch is a conflict.
        version: i64,
    },
    Flag {
        flag: String,
        update: FlagUpdate,
        version: i64,
    },
    Segment {
        segment: Segment,
        /// 0 creates the segment.
        version: i64,
    },
    DeleteSegment {
        segment: String,
    },
    /// One step of a rollout: the fallthrough serves `to` to `percent` of the units and `from` to
    /// the rest. It is applied only when the flag is as the step before left it.
    Rollout {
        flag: String,
        environment: String,
        from: String,
        to: String,
        /// Thousandths of a percent that `to` has now, 0 at the start.
        previous: u32,
        /// Thousandths of a percent that `to` gets, up to 100000.
        percent: u32,
    },
    /// A step of a rollout that watches metrics. A kind of its own, so that a replica of an
    /// earlier version cannot read it and therefore cannot apply it without looking at them.
    GuardedRollout {
        flag: String,
        environment: String,
        from: String,
        to: String,
        previous: u32,
        percent: u32,
        guard: Guard,
    },
}

/// What a rollout watches, and what it does when that gets worse.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Guard {
    /// 1 to 5 metrics. A step that shows one of them significantly worse is not followed by
    /// another one.
    pub metrics: Vec<GuardMetric>,
    #[serde(default)]
    pub action: GuardAction,
    /// How many units each variant needs in a step before the next one runs, 100 by default.
    #[serde(default = "default_min_units")]
    pub min_units: u32,
}

fn default_min_units() -> u32 {
    100
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuardMetric {
    /// The name of the event that applications track.
    pub event: String,
    pub kind: MetricKind,
    /// An increase is harm, as for errors or the time that something takes.
    #[serde(default)]
    pub lower_is_better: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GuardAction {
    /// The rollout stays as it is, and a person decides.
    #[default]
    Pause,
    /// The old variant is served again.
    Rollback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MetricKind {
    /// Share of units with at least one event.
    Conversion,
    /// Average of the summed event values per unit.
    Mean,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Metric {
    /// Name of the event sent by applications.
    pub event: String,
    pub kind: MetricKind,
    /// A guardrail must not get worse. It is not a success criterion.
    #[serde(default)]
    pub guardrail: bool,
    /// Set when a smaller value is better, such as for latency.
    #[serde(default)]
    pub lower_is_better: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewExperiment {
    pub key: String,
    pub name: String,
    #[serde(default)]
    pub hypothesis: String,
    pub environment: String,
    pub flag: String,
    pub control_variant: String,
    pub metrics: Vec<Metric>,
}

/// Keys appear in URLs, labels and file formats.
pub fn valid_key(key: &str) -> bool {
    (1..=100).contains(&key.len())
        && key.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Flag keys are chosen by existing applications, so more is allowed.
pub fn valid_flag_key(key: &str) -> bool {
    (1..=200).contains(&key.len())
        && key.starts_with(|c: char| c.is_ascii_alphanumeric())
        && key.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_rule_has_no_unknown_fields() {
        let right = json!({"name": "", "match": "any", "serve": {"variant": "on"},
            "conditions": [{"attribute": "a", "operator": "exists", "values": []}]});
        let rule: Rule = serde_json::from_value(right.clone()).unwrap();
        assert_eq!(serde_json::to_value(&rule).unwrap(), right);
        let segment = serde_json::to_value(&rule.when).unwrap();
        assert_eq!(serde_json::from_value::<Matcher>(segment.clone()).unwrap(), rule.when);
        let mistaken = |mut value: Value| {
            value["mode"] = json!("any");
            value
        };
        let error = serde_json::from_value::<Rule>(mistaken(right)).unwrap_err().to_string();
        assert!(error.contains("unknown field `mode`"), "{error}");
        let error = serde_json::from_value::<Matcher>(mistaken(segment)).unwrap_err().to_string();
        assert!(error.contains("unknown field `mode`"), "{error}");
        let schema = schemars::schema_for!(Rule).to_value();
        assert!(schema["properties"]["conditions"].is_object(), "{schema}");
    }

    #[test]
    fn a_mistake_in_a_split_is_not_a_variant() {
        let split = json!([{"variant": "on", "weight": 100_000}]);
        for right in [
            json!({"variant": "on"}),
            json!({"variant": null}),
            json!({"split": split, "bucket_by": null}),
            json!({"split": split, "bucket_by": "company"}),
        ] {
            let serve: Serve = serde_json::from_value(right.clone()).unwrap();
            assert_eq!(serde_json::to_value(serve).unwrap(), right);
        }
        // Some clients write what they leave out as `null`.
        let complete = json!({"variant": null, "split": split, "bucket_by": null});
        let short = json!({"split": split});
        let read = |value: Value| serde_json::from_value::<Serve>(value).unwrap();
        assert_eq!(read(complete), read(short));
        let unnamed = json!({"split": split, "bucket_by": " "});
        let Serve::Split { bucket_by: None, .. } = read(unnamed) else {
            panic!("the users would change groups with every request")
        };
        for (wrong, problem) in [
            (json!({}), "exactly one of"),
            (json!({"variant": "on", "split": split}), "exactly one of"),
            (json!({"variant": "on", "bucket_by": "company"}), "exactly one of"),
            (json!({"value": "on"}), "unknown field `value`"),
            (json!({"split": [{"variant": "on", "weight": 0.5}]}), "expected u32"),
            (json!({"split": [{"variant": "on"}]}), "missing field `weight`"),
        ] {
            let error = serde_json::from_value::<Serve>(wrong.clone()).unwrap_err().to_string();
            assert!(error.contains(problem), "{wrong}: {error}");
        }
        let schema = schemars::schema_for!(Serve).to_value();
        for (serve, required) in
            schema["anyOf"].as_array().unwrap().iter().zip(["split", "variant"])
        {
            assert_eq!(serve["required"], json!([required]));
            assert_eq!(serve["additionalProperties"], false, "{schema}");
        }
    }
}
