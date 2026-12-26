//! Types of the management API.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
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
pub struct Rule {
    #[serde(default)]
    pub name: String,
    #[serde(flatten)]
    pub when: Matcher,
    pub serve: Serve,
}

/// Conditions of a rule or segment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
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
    /// if the positive one does not. Send versions and parts of a text as text: `"2.0"`.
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Serve {
    Split {
        split: Vec<Weighted>,
        /// Attribute that is kept together, by default the targeting key.
        #[serde(default)]
        bucket_by: Option<String>,
    },
    Variant {
        /// `null` lets applications use their own default.
        variant: Option<String>,
    },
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

/// Omitted fields stay unchanged.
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

/// Some clients keep every number with a fraction, and `1.0` is an integer in JSON Schema.
pub fn whole(value: &Value) -> Option<i64> {
    // Above this, not every whole number can be written with a fraction.
    const EXACT: f64 = (1_i64 << 53) as f64;
    let float = || value.as_f64().filter(|v| v.fract() == 0.0 && v.abs() <= EXACT);
    value.as_i64().or_else(|| float().map(|v| v as i64))
}
