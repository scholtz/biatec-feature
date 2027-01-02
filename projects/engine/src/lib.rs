//! Evaluation of flagd flag definitions.
//!
//! The same code validates definitions in the control plane before they are
//! published and evaluates them in the edge. Loading never panics: any problem
//! in a definition is a [`DefinitionError`].

mod bucketing;
mod logic;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub use logic::{MAX_DEPTH, MAX_STEPS, memory_of, truthy};

/// Largest accepted flag definition document.
pub const MAX_DEFINITION_BYTES: usize = 2 * 1024 * 1024;
/// Largest accepted number of flags in one document.
pub const MAX_FLAGS: usize = 5_000;
/// Most memory for the rules of one document, in which every reference is
/// replaced by a copy of its target.
pub const MAX_EXPANDED_BYTES: usize = 1024 * 1024 * 1024;

pub type Context = Map<String, Value>;

/// Longest name or text that a [`RuleError`] keeps, in bytes. A broken evaluator
/// is in the error of every flag that uses it.
const MAX_ERROR_TEXT: usize = 200;

fn short(text: &str) -> String {
    if text.len() <= MAX_ERROR_TEXT {
        return text.to_owned();
    }
    // `floor_char_boundary` is newer than the oldest Rust that the workspace builds with.
    let end = (0..=MAX_ERROR_TEXT).rev().find(|&i| text.is_char_boundary(i)).unwrap_or(0);
    format!("{}...", &text[..end])
}

/// Like [`memory_of`], with the names in objects, which a copy of the metadata
/// holds too.
fn metadata_memory(map: &Map<String, Value>) -> usize {
    map.iter().map(|(key, value)| 32 + key.len() + nested_metadata_memory(value)).sum()
}

fn nested_metadata_memory(value: &Value) -> usize {
    match value {
        Value::Object(map) => 700 + metadata_memory(map),
        Value::Array(items) => 32 + items.iter().map(nested_metadata_memory).sum::<usize>(),
        other => memory_of(other),
    }
}

/// Why a single flag or rule cannot be used.
#[derive(Debug, Clone, thiserror::Error, PartialEq)]
pub enum RuleError {
    #[error("{0}")]
    Json(String),
    #[error("at least one variant is required")]
    NoVariants,
    #[error("default variant '{0}' does not exist")]
    UnknownDefault(String),
    #[error("targeting is nested deeper than {MAX_DEPTH} levels")]
    TooDeep,
    #[error("targeting is too large after its references were replaced")]
    TooLarge,
    #[error("unknown evaluator '{0}'")]
    UnknownEvaluator(String),
    #[error("a rule must have exactly one operator")]
    NotOneOperator,
    #[error("unknown operator '{0}'")]
    UnknownOperator(String),
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum DefinitionError {
    #[error("definition is {0} bytes, the limit is {MAX_DEFINITION_BYTES}")]
    TooLarge(usize),
    #[error("definition has {0} flags, the limit is {MAX_FLAGS}")]
    TooManyFlags(usize),
    #[error("invalid definition: {0}")]
    Json(String),
    #[error("flag '{flag}': {error}")]
    Flag { flag: String, error: RuleError },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Reason {
    Static,
    Default,
    TargetingMatch,
    /// A percentage split took part in the decision.
    Split,
    Disabled,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Static => "STATIC",
            Self::Default => "DEFAULT",
            Self::TargetingMatch => "TARGETING_MATCH",
            Self::Split => "SPLIT",
            Self::Disabled => "DISABLED",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Evaluation<'a> {
    /// `None` means that the caller must use its own default value.
    pub value: Option<&'a Value>,
    pub variant: Option<&'a str>,
    pub reason: Reason,
    pub metadata: &'a Map<String, Value>,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum EvaluationError {
    #[error("flag '{0}' was not found")]
    FlagNotFound(String),
    #[error("flag '{flag}' has an invalid definition: {error}")]
    InvalidFlag { flag: String, error: RuleError },
    #[error("targeting of flag '{flag}' returned unknown variant '{variant}'")]
    UnknownVariant { flag: String, variant: String },
    #[error("targeting of flag '{0}' needs too many steps")]
    TooManySteps(String),
}

impl EvaluationError {
    /// OpenFeature error code.
    pub fn code(&self) -> &'static str {
        match self {
            Self::FlagNotFound(_) => "FLAG_NOT_FOUND",
            Self::InvalidFlag { .. } => "PARSE_ERROR",
            Self::UnknownVariant { .. } | Self::TooManySteps(_) => "GENERAL",
        }
    }
}

#[derive(Deserialize)]
struct RawDefinition {
    flags: BTreeMap<String, Value>,
    #[serde(default, rename = "$evaluators")]
    evaluators: Map<String, Value>,
    #[serde(default)]
    metadata: Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawFlag {
    state: State,
    variants: BTreeMap<String, Value>,
    #[serde(default)]
    default_variant: Option<String>,
    #[serde(default)]
    targeting: Option<Value>,
    #[serde(default)]
    metadata: Map<String, Value>,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "UPPERCASE")]
enum State {
    Enabled,
    Disabled,
}

/// How to load a document. The default is what the edge and the control plane use.
#[derive(Debug, Clone, Copy)]
pub struct LoadOptions {
    /// Keeps [`EXPOSURE_MARKER`] and [`MEASUREMENT_MARKER`] in the metadata of
    /// flags, which in-process providers need.
    pub keep_provider_markers: bool,
    /// Like [`MAX_EXPANDED_BYTES`].
    pub max_expanded: usize,
    /// Most memory for the copies of the metadata of the document, of which
    /// every flag holds one. Flags beyond it are invalid.
    pub max_metadata: usize,
}

impl Default for LoadOptions {
    fn default() -> Self {
        Self {
            keep_provider_markers: false,
            max_expanded: MAX_EXPANDED_BYTES,
            max_metadata: usize::MAX,
        }
    }
}

#[derive(Debug, PartialEq)]
struct Flag {
    enabled: bool,
    variants: BTreeMap<String, Value>,
    default_variant: Option<String>,
    targeting: Option<Value>,
    metadata: Map<String, Value>,
}

/// Metadata of a flag with a running experiment, in the definition for
/// in-process providers only.
pub const EXPOSURE_MARKER: &str = "biatecExposure";
/// Names what is measured, next to `EXPOSURE_MARKER`: a unit that was reported for another one
/// counts for this one only when it is reported again.
pub const MEASUREMENT_MARKER: &str = "biatecMeasurement";

/// A validated, immutable set of flags.
#[derive(Debug, Default)]
pub struct FlagSet {
    /// A flag that cannot be used keeps the reason why.
    flags: BTreeMap<String, Result<Flag, RuleError>>,
    pub metadata: Map<String, Value>,
    /// Memory in bytes for the rules, with a copy for every reference.
    pub expanded: usize,
}

impl FlagSet {
    /// Loads a document and isolates problems: an invalid flag evaluates to
    /// `PARSE_ERROR` while all other flags keep working. Used for serving.
    pub fn load(json: &str) -> Result<Self, DefinitionError> {
        Self::load_with(json, LoadOptions::default())
    }

    /// Like `load`, with other options.
    pub fn load_with(json: &str, options: LoadOptions) -> Result<Self, DefinitionError> {
        let LoadOptions { max_expanded, mut max_metadata, .. } = options;
        let mut budget = max_expanded;
        if json.len() > MAX_DEFINITION_BYTES {
            return Err(DefinitionError::TooLarge(json.len()));
        }
        let raw: RawDefinition =
            serde_json::from_str(json).map_err(|e| DefinitionError::Json(e.to_string()))?;
        if raw.flags.len() > MAX_FLAGS {
            return Err(DefinitionError::TooManyFlags(raw.flags.len()));
        }
        let shared = metadata_memory(&raw.metadata);
        let flags = raw
            .flags
            .into_iter()
            .map(|(key, flag)| {
                let flag = serde_json::from_value(flag)
                    .map_err(|e| RuleError::Json(short(&e.to_string())))
                    .and_then(|flag| {
                        max_metadata =
                            max_metadata.checked_sub(shared).ok_or(RuleError::TooLarge)?;
                        Flag::new(flag, &raw.evaluators, &raw.metadata, &mut budget)
                    })
                    .map(|mut flag| {
                        if !options.keep_provider_markers {
                            flag.metadata.remove(EXPOSURE_MARKER);
                            flag.metadata.remove(MEASUREMENT_MARKER);
                        }
                        flag
                    });
                (key, flag)
            })
            .collect();
        Ok(Self { flags, metadata: raw.metadata, expanded: max_expanded - budget })
    }

    /// Loads a document and rejects it if any flag is invalid. Used before
    /// publishing.
    pub fn parse(json: &str) -> Result<Self, DefinitionError> {
        Self::parse_within(json, MAX_EXPANDED_BYTES)
    }

    /// Like `parse`, with a lower limit than [`MAX_EXPANDED_BYTES`].
    pub fn parse_within(json: &str, max_expanded: usize) -> Result<Self, DefinitionError> {
        let set = Self::load_with(json, LoadOptions { max_expanded, ..Default::default() })?;
        match set.flags.iter().find_map(|(key, flag)| Some((key, flag.as_ref().err()?))) {
            Some((flag, error)) => {
                Err(DefinitionError::Flag { flag: flag.clone(), error: error.clone() })
            }
            None => Ok(set),
        }
    }

    /// Keys of the flags that were added, removed, or answer differently than
    /// in `previous`: by their own definition, by an evaluator they use, or by
    /// the metadata of the document. Sorted.
    pub fn changed_keys(&self, previous: &Self) -> Vec<String> {
        let added_or_changed = self
            .flags
            .iter()
            .filter(|(key, flag)| previous.flags.get(*key) != Some(*flag))
            .map(|(key, _)| key);
        let removed = previous.flags.keys().filter(|key| !self.flags.contains_key(*key));
        let mut keys: Vec<String> = added_or_changed.chain(removed).cloned().collect();
        keys.sort();
        keys
    }

    /// The flags that cannot be used, and why.
    pub fn invalid(&self) -> impl Iterator<Item = (&str, &RuleError)> {
        self.flags.iter().filter_map(|(key, flag)| Some((key.as_str(), flag.as_ref().err()?)))
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.flags.keys().map(String::as_str)
    }

    pub fn has_variant(&self, flag: &str, variant: &str) -> bool {
        matches!(self.flags.get(flag), Some(Ok(flag)) if flag.variants.contains_key(variant))
    }

    pub fn len(&self) -> usize {
        self.flags.len()
    }

    pub fn is_empty(&self) -> bool {
        self.flags.is_empty()
    }

    /// Evaluates one flag. `now` is the unix time in seconds.
    pub fn evaluate(
        &self,
        key: &str,
        context: &Value,
        now: i64,
    ) -> Result<Evaluation<'_>, EvaluationError> {
        self.evaluate_within(key, context, now, &mut { MAX_STEPS })
    }

    /// Takes the steps off `left`, for requests that evaluate several flags.
    /// One flag gets at most [`MAX_STEPS`].
    pub fn evaluate_within(
        &self,
        key: &str,
        context: &Value,
        now: i64,
        left: &mut u64,
    ) -> Result<Evaluation<'_>, EvaluationError> {
        let flag =
            self.flags.get(key).ok_or_else(|| EvaluationError::FlagNotFound(key.to_owned()))?;
        let flag = flag.as_ref().map_err(|error| EvaluationError::InvalidFlag {
            flag: key.to_owned(),
            error: error.clone(),
        })?;
        if !flag.enabled {
            return Ok(flag.fallback(Reason::Disabled));
        }
        let Some(targeting) = &flag.targeting else {
            return Ok(match flag.default_variant {
                Some(_) => flag.default(Reason::Static),
                None => flag.fallback(Reason::Default),
            });
        };
        let (result, split) = logic::evaluate_with_split(targeting, context, key, now, left)
            .ok_or_else(|| EvaluationError::TooManySteps(key.to_owned()))?;
        let variant = match result {
            Value::Null => return Ok(flag.default(Reason::Default)),
            Value::String(s) => s,
            other => other.to_string(),
        };
        match flag.variants.get_key_value(&variant) {
            Some((variant, value)) => Ok(Evaluation {
                value: Some(value),
                variant: Some(variant),
                reason: if split { Reason::Split } else { Reason::TargetingMatch },
                metadata: &flag.metadata,
            }),
            None => Err(EvaluationError::UnknownVariant { flag: key.to_owned(), variant }),
        }
    }
}

impl Flag {
    fn new(
        raw: RawFlag,
        evaluators: &Map<String, Value>,
        set_metadata: &Map<String, Value>,
        budget: &mut usize,
    ) -> Result<Self, RuleError> {
        if raw.variants.is_empty() {
            return Err(RuleError::NoVariants);
        }
        if let Some(default) = &raw.default_variant
            && !raw.variants.contains_key(default)
        {
            return Err(RuleError::UnknownDefault(short(default)));
        }
        let targeting = match raw.targeting {
            Some(Value::Object(rule)) if rule.is_empty() => None,
            Some(Value::Null) | None => None,
            Some(rule) => Some(logic::prepare(&rule, evaluators, budget)?),
        };
        let mut metadata = set_metadata.clone();
        metadata.extend(raw.metadata);
        Ok(Self {
            enabled: raw.state == State::Enabled,
            variants: raw.variants,
            default_variant: raw.default_variant,
            targeting,
            metadata,
        })
    }

    fn fallback(&self, reason: Reason) -> Evaluation<'_> {
        Evaluation { value: None, variant: None, reason, metadata: &self.metadata }
    }

    fn default(&self, reason: Reason) -> Evaluation<'_> {
        let variant = self.default_variant.as_deref();
        Evaluation {
            value: variant.and_then(|v| self.variants.get(v)),
            variant,
            reason,
            metadata: &self.metadata,
        }
    }
}

/// Replaces `$ref`s by the rules they point to, and validates the result.
/// `budget` is the memory in bytes that is left for this and further rules.
pub fn inline_references(
    rule: &Value,
    evaluators: &Map<String, Value>,
    budget: &mut usize,
) -> Result<Value, RuleError> {
    logic::prepare(rule, evaluators, budget)
}

/// A standalone boolean rule, for example experiment eligibility.
#[derive(Debug)]
pub struct Condition(Value);

impl Condition {
    pub fn parse(json: &str) -> Result<Self, RuleError> {
        let rule = serde_json::from_str(json).map_err(|e| RuleError::Json(e.to_string()))?;
        logic::prepare(&rule, &Map::new(), &mut { MAX_EXPANDED_BYTES }).map(Self)
    }

    pub fn matches(&self, flag_key: &str, context: &Value, now: i64, left: &mut u64) -> bool {
        logic::evaluate(&self.0, context, flag_key, now, left).is_some_and(|value| truthy(&value))
    }
}
