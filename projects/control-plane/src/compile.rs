//! Translates structured rules to the flagd definition format.

use std::collections::BTreeMap;

use biatec_engine::{FlagSet, MAX_DEFINITION_BYTES};
use biatec_proto::sync::SnapshotContent;
use serde_json::{Map, Value, json};

use crate::db::NewGuard;
use crate::messages::Message;
use crate::model::{
    Condition, FULL_WEIGHT, FlagConfig, FlagType, MatchMode, Matcher, Operator, Serve,
};

pub struct Flag {
    pub key: String,
    pub flag_type: FlagType,
    pub variants: BTreeMap<String, Value>,
    pub metadata: BTreeMap<String, Value>,
    pub client_visible: bool,
    pub config: FlagConfig,
}

pub struct RunningExperiment {
    pub id: String,
    pub key: String,
    pub flag: String,
}

/// Everything that determines the snapshot of one project and environment.
pub struct Source {
    pub project: String,
    pub flags: Vec<Flag>,
    pub segments: BTreeMap<String, Matcher>,
    pub experiments: Vec<RunningExperiment>,
    /// Experiments that still wait for their start need the metrics as well.
    pub collect_metrics: bool,
    /// See `SnapshotContent::over_free_until`.
    pub over_free_until: i64,
    pub sdk_keys: Vec<biatec_proto::sync::SdkKey>,
    /// Memory for the rules after every reference was replaced by a copy.
    pub max_expanded: usize,
}

type Result<T> = std::result::Result<T, Message>;

pub fn compile(source: &Source) -> Result<SnapshotContent> {
    compile_sized(source).map(|(content, _)| content)
}

/// Also returns the size that `max_expanded` limits.
pub fn compile_sized(source: &Source) -> Result<(SnapshotContent, usize)> {
    // Disabled flags are not in the snapshot, but they are checked as well.
    let segments: usize = source.segments.values().map(least).sum();
    let size = segments + source.flags.iter().map(least_of_flag).sum::<usize>();
    if size > source.max_expanded {
        return Err(Message::DefinitionTooLarge {
            size: size.to_string().into(),
            limit: source.max_expanded.to_string().into(),
        });
    }
    let mut evaluators = Map::new();
    for (key, matcher) in &source.segments {
        let rule = fits([matcher])
            .and_then(|()| matcher_logic(matcher, None))
            .map_err(|e| Message::InSegment { segment: key.into(), problem: e.into() })?;
        evaluators.insert(segment_ref(key), rule);
    }
    let mut flags = Map::new();
    let mut experiments = Vec::new();
    let mut budget = source.max_expanded;
    for flag in &source.flags {
        let mut compiled = flag_definition(flag, &source.segments)
            .map_err(|e| Message::InFlag { flag: (&flag.key).into(), problem: e.into() })?;
        let running = || source.experiments.iter().filter(|e| e.flag == flag.key);
        // An in-process provider cannot tell if the unit takes part, but it
        // can say that an experiment is running, and the edge decides.
        if compiled["state"] == "ENABLED"
            && let Some(experiment) = running().next()
        {
            compiled["metadata"][biatec_engine::EXPOSURE_MARKER] = true.into();
            // A provider that remembers whom it has reported starts anew when this changes: the
            // windows of guarded rollouts, which are replaced with every step.
            if NewGuard::is_key(&experiment.key) {
                compiled["metadata"][biatec_engine::MEASUREMENT_MARKER] =
                    experiment.key.clone().into();
            }
        }
        flags.insert(flag.key.clone(), compiled);
        for experiment in running() {
            experiments.push(biatec_proto::sync::Experiment {
                id: experiment.id.clone(),
                key: experiment.key.clone(),
                flag_key: flag.key.clone(),
                eligibility: eligibility(&flag.config, source, &evaluators, &mut budget)?
                    .to_string(),
            });
        }
    }
    let mut document = json!({
        "$schema": "https://flagd.dev/schema/v0/flags.json",
        "metadata": { "flagSetId": source.project },
        "flags": flags,
    });
    if !evaluators.is_empty() {
        document["$evaluators"] = evaluators.into();
    }
    let flag_configuration = document.to_string();
    // The edge loads snapshots with the same code. What passes here is served.
    let set = FlagSet::parse_within(&flag_configuration, source.max_expanded)?;
    let size = size.max(set.expanded).max(source.max_expanded - budget);
    let content = SnapshotContent {
        flag_configuration,
        client_visible_flags: source
            .flags
            .iter()
            .filter(|f| f.client_visible)
            .map(|f| f.key.clone())
            .collect(),
        sdk_keys: source.sdk_keys.clone(),
        experiments,
        collect_metrics: source.collect_metrics,
        over_free_until: source.over_free_until,
    };
    Ok((content, size))
}

/// The part of a snapshot that applications can observe. Disabled flags are
/// left out, because applications use their own default for them.
pub fn observable(content: &SnapshotContent) -> Value {
    let mut document: Value =
        serde_json::from_str(&content.flag_configuration).unwrap_or(Value::Null);
    let visible = &content.client_visible_flags;
    let mut used = String::new();
    if let Some(flags) = document["flags"].as_object_mut() {
        flags.retain(|_, flag| flag["state"] == "ENABLED");
        for (key, flag) in flags.iter_mut() {
            flag["client_visible"] = visible.contains(key).into();
            // Starting an experiment changes nothing that applications get.
            if let Some(metadata) = flag.get_mut("metadata").and_then(Value::as_object_mut) {
                metadata.remove(biatec_engine::EXPOSURE_MARKER);
                metadata.remove(biatec_engine::MEASUREMENT_MARKER);
                if metadata.is_empty() {
                    flag.as_object_mut().map(|f| f.remove("metadata"));
                }
            }
            used += &flag["targeting"].to_string();
        }
    }
    if let Some(evaluators) = document.get_mut("$evaluators").and_then(Value::as_object_mut) {
        evaluators.retain(|name, _| used.contains(&format!("\"$ref\":\"{name}\"")));
        if evaluators.is_empty() {
            document.as_object_mut().map(|d| d.remove("$evaluators"));
        }
    }
    document
}

pub fn validate_variants(flag_type: FlagType, variants: &BTreeMap<String, Value>) -> Result<()> {
    if variants.is_empty() {
        return Err(Message::VariantRequired);
    }
    if let Some(name) = variants.keys().find(|k| k.is_empty() || k.len() > 100) {
        return Err(Message::VariantNameLength { variant: name.into() });
    }
    match variants.iter().find(|(_, value)| !flag_type.accepts(value)) {
        Some((name, _)) => Err(Message::VariantType { variant: name.into() }),
        None => Ok(()),
    }
}

/// Names that the edge adds itself.
const RESERVED_METADATA: &[&str] = &[
    "flagSetId",
    "revision",
    "experiment",
    "reason",
    biatec_engine::EXPOSURE_MARKER,
    biatec_engine::MEASUREMENT_MARKER,
];
const MAX_METADATA: usize = 50;

pub fn validate_metadata(metadata: &BTreeMap<String, Value>) -> Result<()> {
    // A database cannot store NUL characters.
    let long = |text: &str, limit: usize| text.chars().count() > limit || text.contains('\0');
    if metadata.len() > MAX_METADATA
        || metadata.keys().any(|name| name.is_empty() || long(name, 100))
        || metadata.values().filter_map(Value::as_str).any(|text| long(text, 1_000))
    {
        return Err(Message::MetadataLimits);
    }
    for (name, value) in metadata {
        if RESERVED_METADATA.contains(&name.as_str()) {
            return Err(Message::MetadataReserved { name: name.into() });
        }
        if !(value.is_string() || value.is_number() || value.is_boolean()) {
            return Err(Message::MetadataValue { name: name.into() });
        }
    }
    Ok(())
}

fn flag_definition(flag: &Flag, segments: &BTreeMap<String, Matcher>) -> Result<Value> {
    validate_variants(flag.flag_type, &flag.variants)?;
    let config = &flag.config;
    let known = |variant: &str| match flag.variants.contains_key(variant) {
        true => Ok(()),
        false => Err(Message::VariantNotFound { variant: variant.into() }),
    };
    // Problems must not surface only when somebody enables the flag, so a
    // disabled flag is checked in full.
    if let Some(off) = &config.off_variant {
        known(off)?;
    }
    for serve in config.rules.iter().map(|r| &r.serve).chain([&config.fallthrough]) {
        validate_serve(serve, known)?;
    }
    let targeting = targeting(&flag.key, config, segments)?;
    let default = match &config.fallthrough {
        Serve::Variant { variant } => variant.clone(),
        // Used when the unit cannot be determined.
        Serve::Split { split, .. } => {
            config.off_variant.clone().or_else(|| split.first().map(|s| s.variant.clone()))
        }
    };

    let mut out = json!({ "state": "ENABLED", "variants": flag.variants });
    match (config.enabled, &config.off_variant) {
        (true, _) => {
            out["defaultVariant"] = default.into();
            if let Some(targeting) = targeting {
                out["targeting"] = targeting;
            }
        }
        (false, Some(off)) => out["defaultVariant"] = off.clone().into(),
        (false, None) => out["state"] = "DISABLED".into(),
    }
    // Nothing about a disabled flag may reach applications, because changes to
    // it do not need approval in protected environments.
    if !flag.metadata.is_empty() && out["state"] == "ENABLED" {
        out["metadata"] = json!(flag.metadata);
    }
    Ok(out)
}

fn validate_serve(serve: &Serve, known: impl Fn(&str) -> Result<()>) -> Result<()> {
    match serve {
        Serve::Variant { variant } => variant.as_deref().map_or(Ok(()), known),
        Serve::Split { split, .. } => {
            split.iter().try_for_each(|s| known(&s.variant))?;
            let total: u64 = split.iter().map(|s| u64::from(s.weight)).sum();
            if total != u64::from(FULL_WEIGHT) {
                return Err(Message::WeightSum {
                    total: total.to_string().into(),
                    expected: FULL_WEIGHT.to_string().into(),
                });
            }
            Ok(())
        }
    }
}

fn targeting(
    flag: &str,
    config: &FlagConfig,
    segments: &BTreeMap<String, Matcher>,
) -> Result<Option<Value>> {
    if let Some(custom) = &config.custom {
        if !matches!(config.fallthrough, Serve::Variant { .. }) {
            return Err(Message::CustomNeedsVariant);
        }
        return Ok(Some(custom.clone()));
    }
    let mut branches = Vec::new();
    // A disabled flag is not in the definition, and must not stop other changes.
    if config.enabled {
        fits(config.rules.iter().map(|rule| &rule.when))?;
    }
    for rule in &config.rules {
        branches.push(matcher_logic(&rule.when, Some(segments))?);
        branches.push(serve_logic(flag, &rule.serve));
    }
    // A fallthrough variant is the flagd default variant, not a branch. The
    // reason is then DEFAULT or STATIC instead of TARGETING_MATCH.
    if let Serve::Split { .. } = config.fallthrough {
        let split = serve_logic(flag, &config.fallthrough);
        if branches.is_empty() {
            return Ok(Some(split));
        }
        branches.push(split);
    }
    Ok((!branches.is_empty()).then(|| json!({ "if": branches })))
}

fn serve_logic(flag: &str, serve: &Serve) -> Value {
    match serve {
        Serve::Variant { variant } => json!(variant),
        Serve::Split { split, bucket_by } => {
            let mut args = Vec::new();
            if let Some(attribute) = bucket_by.as_deref().filter(|a| *a != "targetingKey") {
                let value = json!({ "var": attribute });
                // The flag key keeps the buckets of different flags independent.
                args.push(json!({ "if": [value, { "cat": [flag, ":", value] }, null] }));
            }
            args.extend(split.iter().map(|s| json!([s.variant, s.weight])));
            json!({ "fractional": args })
        }
    }
}

/// True for units that no rule catches, so that they reach the split.
/// It lives outside the document, so it has no references.
fn eligibility(
    config: &FlagConfig,
    source: &Source,
    evaluators: &Map<String, Value>,
    budget: &mut usize,
) -> Result<Value> {
    if !config.enabled || config.custom.is_some() {
        return Ok(json!(false));
    }
    let mut rules = Vec::new();
    for rule in &config.rules {
        let rule = matcher_logic(&rule.when, Some(&source.segments))?;
        rules.push(biatec_engine::inline_references(&rule, evaluators, budget)?);
    }
    Ok(match rules.is_empty() {
        true => json!(true),
        false => json!({ "!": [{ "or": rules }] }),
    })
}

/// flagd accepts only word characters in references. Segment keys have no
/// underscore, so names stay unique.
fn segment_ref(key: &str) -> String {
    format!("segment_{}", key.replace('-', "_"))
}

/// Bytes that the rule for the matcher has at least.
fn least(matcher: &Matcher) -> usize {
    use Operator as Op;
    let of_condition = |c: &Condition| {
        let texts: usize = c.values.iter().filter_map(Value::as_str).map(str::len).sum();
        let each = match c.operator {
            Op::OneOf | Op::NotOneOf => 2,
            Op::Before | Op::After => 1_000,
            Op::GreaterThan | Op::GreaterOrEqual | Op::LessThan | Op::LessOrEqual => 50,
            _ => 20,
        };
        // The attribute is written into the rule of every value, and the numbers above
        // include short names only. Without this, a small request could make gigabytes.
        let copies = match c.operator {
            Op::InSegment | Op::NotInSegment => 0,
            Op::OneOf | Op::NotOneOf | Op::Exists | Op::NotExists => 1,
            Op::Before | Op::After => 20 * c.values.len(),
            Op::GreaterThan | Op::GreaterOrEqual | Op::LessThan | Op::LessOrEqual => {
                2 * c.values.len()
            }
            _ => c.values.len(),
        };
        texts + c.values.len() * each + copies * c.attribute.len().saturating_sub(16)
    };
    matcher.conditions.iter().map(of_condition).sum()
}

fn least_of_flag(flag: &Flag) -> usize {
    let conditions = flag.config.rules.iter().flat_map(|rule| &rule.when.conditions);
    let values: usize = conditions.map(|c| c.values.len() * size_of::<Value>()).sum();
    let rules: usize = flag.config.rules.iter().map(|rule| least(&rule.when)).sum();
    let custom = flag.config.custom.as_ref().map_or(0, biatec_engine::memory_of);
    let metadata: usize = flag.metadata.values().filter_map(Value::as_str).map(str::len).sum();
    rules + values + custom + metadata
}

/// Refuses lists of values that cannot fit into a definition, before the rules
/// are built for them: a date of 10 characters becomes more than 1,000.
pub fn fits<'a>(matchers: impl IntoIterator<Item = &'a Matcher>) -> Result<()> {
    let size: usize = matchers.into_iter().map(least).sum();
    match size > MAX_DEFINITION_BYTES {
        true => Err(Message::DefinitionTooLarge {
            size: size.to_string().into(),
            limit: MAX_DEFINITION_BYTES.to_string().into(),
        }),
        false => Ok(()),
    }
}

/// `segments` is `None` inside a segment, which cannot refer to others.
pub fn matcher_logic(
    matcher: &Matcher,
    segments: Option<&BTreeMap<String, Matcher>>,
) -> Result<Value> {
    if matcher.conditions.is_empty() {
        return Err(Message::ConditionRequired);
    }
    let mut conditions = Vec::new();
    for condition in &matcher.conditions {
        conditions.push(condition_logic(condition, segments)?);
    }
    Ok(match (conditions.len(), matcher.mode) {
        (1, _) => conditions.remove(0),
        (_, MatchMode::All) => json!({ "and": conditions }),
        (_, MatchMode::Any) => json!({ "or": conditions }),
    })
}

fn condition_logic(
    condition: &Condition,
    segments: Option<&BTreeMap<String, Matcher>>,
) -> Result<Value> {
    use Operator as Op;
    let Condition { attribute, operator, values } = condition;
    let is_segment = matches!(operator, Op::InSegment | Op::NotInSegment);
    if attribute.is_empty() && !is_segment {
        return Err(Message::AttributeRequired);
    }
    if values.is_empty() && !matches!(operator, Op::Exists | Op::NotExists) {
        return Err(Message::ValueRequired { attribute: attribute.into() });
    }
    let var = json!({ "var": attribute });
    let any = |make: &dyn Fn(&Value) -> Result<Value>| -> Result<Value> {
        let mut parts = values.iter().map(make).collect::<Result<Vec<_>>>()?;
        Ok(if parts.len() == 1 { parts.remove(0) } else { json!({ "or": parts }) })
    };
    let not = |rule: Value| json!({ "!": [rule] });
    let text = |value: &Value| match value {
        Value::String(s) => Ok(s.clone()),
        Value::Number(n) => Ok(n.to_string()),
        _ => Err(Message::ValueNotText { attribute: attribute.into() }),
    };
    let number = |op: &'static str| {
        any(&|value| {
            let n = match value {
                Value::Number(n) => Value::Number(n.clone()),
                Value::String(s) => serde_json::from_str(s.trim())
                    .ok()
                    .filter(Value::is_number)
                    .ok_or_else(|| Message::NotANumber { value: s.into() })?,
                _ => return Err(Message::ValueNotNumber { attribute: attribute.into() }),
            };
            // JsonLogic treats a missing attribute as 0.
            Ok(json!({ "and": [{ "!=": [var, null] }, { op: [var, n] }] }))
        })
    };
    // JsonLogic has no dates. The digits of an ISO 8601 text, read as a number
    // such as 20270131120000, sort by time. Numbers and not text, because the
    // libraries of some languages only compare numbers. Only UTC is accepted:
    // with another offset the condition does not hold. Whole seconds make
    // `before` and `after` exact opposites.
    const PARTS: [(usize, usize); 6] = [(0, 4), (5, 2), (8, 2), (11, 2), (14, 2), (17, 2)];
    let time = |op: &'static str| {
        any(&|value| {
            let moment = utc(value).ok_or_else(|| Message::NotATime {
                value: value.as_str().map_or_else(|| value.to_string(), str::to_owned).into(),
            })?;
            // Some libraries fail on `substr` of something else than text, or
            // on comparing an object with null. A missing attribute has no "-".
            let text = json!({ "cat": [var, ""] });
            // A date alone means its first second.
            let full = json!({ "cat": [var, "T00:00:00"] });
            let digits: Vec<Value> = PARTS
                .iter()
                .map(|(start, length)| json!({ "substr": [full, start, length] }))
                .collect();
            let is = |at: usize, c: &str| json!({ "==": [{ "substr": [text, at, 1] }, c] });
            // Some libraries fail on comparing other text with a number, and
            // placeholders such as 0000-00-00 are not dates.
            let part = |at: usize, length: usize, allowed: Value| json!({ "in": [{ "substr": [full, at, length] }, allowed] });
            let two = |range: std::ops::RangeInclusive<u8>| -> Value {
                range.map(|n| format!("{n:02}")).collect()
            };
            let digit = |at: usize| part(at, 1, "0123456789".into());
            let possible = json!([
                digit(0),
                digit(1),
                digit(2),
                digit(3),
                part(5, 2, two(1..=12)),
                part(8, 2, two(1..=31)),
                part(11, 2, two(0..=23)),
                part(14, 1, "012345".into()),
                digit(15),
                part(17, 1, "0123456".into()),
                digit(18),
            ]);
            Ok(json!({ "and": [
                is(4, "-"),
                is(7, "-"),
                { "or": [
                    is(10, ""),
                    { "and": [is(16, ":"), { "or": [
                        { "ends_with": [text, "Z"] },
                        { "ends_with": [text, "+00:00"] },
                    ] }] },
                ] },
                { "and": possible },
                { op: [{ "cat": digits }, moment] },
            ] }))
        })
    };
    let semver = |op: &str| any(&|value| Ok(json!({ "sem_ver": [var, op, text(value)?] })));
    Ok(match operator {
        Op::OneOf => one_of(&var, values),
        Op::NotOneOf => not(one_of(&var, values)),
        Op::Contains => any(&|v| Ok(json!({ "in": [text(v)?, var] })))?,
        Op::NotContains => not(any(&|v| Ok(json!({ "in": [text(v)?, var] })))?),
        Op::StartsWith => any(&|v| Ok(json!({ "starts_with": [var, text(v)?] })))?,
        Op::EndsWith => any(&|v| Ok(json!({ "ends_with": [var, text(v)?] })))?,
        Op::GreaterThan => number(">")?,
        Op::GreaterOrEqual => number(">=")?,
        Op::LessThan => number("<")?,
        Op::LessOrEqual => number("<=")?,
        Op::SemverEqual => semver("=")?,
        Op::SemverGreater => semver(">")?,
        Op::SemverGreaterOrEqual => semver(">=")?,
        Op::SemverLess => semver("<")?,
        Op::SemverLessOrEqual => semver("<=")?,
        Op::Before => time("<")?,
        Op::After => time(">=")?,
        Op::Exists => json!({ "!=": [var, null] }),
        Op::NotExists => json!({ "==": [var, null] }),
        Op::InSegment | Op::NotInSegment => {
            let segments = segments.ok_or(Message::SegmentInSegment)?;
            let rule = any(&|value| {
                let key = text(value)?;
                match segments.contains_key(&key) {
                    true => Ok(json!({ "$ref": segment_ref(&key) })),
                    false => Err(Message::SegmentNotFound { segment: key.into() }),
                }
            })?;
            if *operator == Op::InSegment { rule } else { not(rule) }
        }
    })
}

/// `2027-01-31` or a time with an offset, as the number 20270131000000 in UTC.
fn utc(value: &Value) -> Option<i64> {
    let text = value.as_str()?.trim();
    let text = match text.len() {
        10 => format!("{text}T00:00:00Z"),
        _ => text.to_owned(),
    };
    let format = &time::format_description::well_known::Rfc3339;
    let t = time::OffsetDateTime::parse(&text, format).ok()?;
    let t = t.checked_to_offset(time::UtcOffset::UTC)?;
    let (year, month, day) = t.to_calendar_date();
    let (hour, minute, second) = t.to_hms();
    let parts = [u8::from(month), day, hour, minute, second];
    Some(parts.iter().fold(i64::from(year), |n, part| n * 100 + i64::from(*part)))
}

/// List membership compares types strictly. People enter `5` without knowing
/// whether the application sends a number or text, so both are included.
fn one_of(var: &Value, values: &[Value]) -> Value {
    let mut all = Vec::new();
    for value in values {
        all.push(value.clone());
        match value {
            Value::String(s) => {
                if let Ok(other @ (Value::Number(_) | Value::Bool(_))) = serde_json::from_str(s) {
                    all.push(other);
                }
            }
            Value::Number(_) | Value::Bool(_) => all.push(value.to_string().into()),
            _ => {}
        }
    }
    json!({ "in": [var, all] })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Rule, Weighted};

    fn condition(attribute: &str, operator: Operator, values: Value) -> Condition {
        let values = values.as_array().unwrap().clone();
        Condition { attribute: attribute.into(), operator, values }
    }

    fn all(conditions: Vec<Condition>) -> Matcher {
        Matcher { mode: MatchMode::All, conditions }
    }

    fn variant(name: &str) -> Serve {
        Serve::Variant { variant: Some(name.into()) }
    }

    fn half() -> Serve {
        let part = |v: &str| Weighted { variant: v.into(), weight: FULL_WEIGHT / 2 };
        Serve::Split { split: vec![part("on"), part("off")], bucket_by: None }
    }

    fn source(config: FlagConfig) -> Source {
        Source {
            max_expanded: MAX_DEFINITION_BYTES * 16,
            project: "shop".into(),
            flags: vec![Flag {
                key: "f".into(),
                flag_type: FlagType::Boolean,
                variants: [("on".into(), json!(true)), ("off".into(), json!(false))].into(),
                metadata: BTreeMap::new(),
                client_visible: false,
                config,
            }],
            segments: [(
                "beta-testers".into(),
                all(vec![condition("email", Operator::EndsWith, json!(["@beta.io"]))]),
            )]
            .into(),
            experiments: vec![RunningExperiment {
                id: "1".into(),
                key: "e".into(),
                flag: "f".into(),
            }],
            collect_metrics: false,
            over_free_until: 0,
            sdk_keys: vec![],
        }
    }

    fn config(rules: Vec<Rule>, fallthrough: Serve) -> FlagConfig {
        FlagConfig { enabled: true, off_variant: None, rules, fallthrough, custom: None }
    }

    fn rule(conditions: Vec<Condition>, serve: Serve) -> Rule {
        Rule { name: String::new(), when: all(conditions), serve }
    }

    #[test]
    fn only_enabled_flags_have_to_fit() {
        let dates = vec![json!("2027-01-01"); 3_000];
        let long = condition("at", Operator::Before, json!(dates));
        let mut long = source(config(vec![rule(vec![long], variant("on"))], variant("off")));
        assert!(matches!(compile(&long), Err(Message::InFlag { .. })));
        long.flags[0].config.enabled = false;
        long.max_expanded = usize::MAX;
        assert!(compile(&long).is_ok());
    }

    /// Variant and reason, or `None` when the application default applies.
    fn eval(config: FlagConfig, context: Value) -> (Option<String>, &'static str) {
        let content = compile(&source(config)).unwrap();
        let flags = FlagSet::parse(&content.flag_configuration).unwrap();
        let e = flags.evaluate("f", &context, 0).unwrap();
        (e.variant.map(str::to_owned), e.reason.as_str())
    }

    #[test]
    fn operators() {
        use Operator as Op;
        let cases = [
            (Op::OneOf, json!(["a", "b"]), json!("b"), json!("c")),
            (Op::OneOf, json!(["5"]), json!(5), json!(6)),
            (Op::OneOf, json!([5]), json!("5"), json!("6")),
            (Op::OneOf, json!(["true"]), json!(true), json!(false)),
            (Op::NotOneOf, json!(["a"]), json!("b"), json!("a")),
            (Op::Contains, json!(["mid"]), json!("amidst"), json!("none")),
            (Op::Contains, json!(["admin"]), json!(["user", "admin"]), json!(["user"])),
            (Op::NotContains, json!(["x"]), json!("abc"), json!("axc")),
            (Op::StartsWith, json!(["ab", "cd"]), json!("cde"), json!("e")),
            (Op::EndsWith, json!([".io"]), json!("a.io"), json!(5)),
            (Op::GreaterThan, json!(["5"]), json!(6), json!(5)),
            (Op::LessThan, json!([5]), json!(4), Value::Null),
            (Op::LessOrEqual, json!([5]), json!(5), json!(5.1)),
            (Op::SemverGreaterOrEqual, json!(["2.1"]), json!("2.1.0"), json!("2.0.9")),
            (Op::SemverLess, json!(["2.0.0"]), json!("2.0.0-rc1"), json!("not-a-version")),
            (
                Op::Before,
                json!(["2027-01-31"]),
                json!("2027-01-30T23:59:59.999Z"),
                json!("2027-01-31"),
            ),
            (Op::Before, json!(["2027-01-31"]), json!("2027-01-30"), Value::Null),
            (Op::Before, json!(["2027-01-31"]), json!("2026-12-31T00:00:00+00:00"), json!(5)),
            (
                Op::After,
                json!(["2027-01-31T14:00:00+02:00"]),
                json!("2027-01-31T12:00:00Z"),
                json!("2027-01-31T11:59:59Z"),
            ),
            (
                Op::After,
                json!(["2027-01-31"]),
                json!("2027-01-31"),
                json!("2027-03-01T00:00:00+02:00"),
            ),
            (Op::After, json!(["2027-01-31"]), json!("2028-01-01"), Value::Null),
            (Op::After, json!(["2027-01-31"]), json!("2028-01-01"), json!(1_900_000_000)),
            (Op::Exists, json!([]), json!("x"), Value::Null),
            (Op::NotExists, json!([]), Value::Null, json!("x")),
        ];
        for (operator, values, matching, other) in cases {
            for (value, expected) in [(matching, "on"), (other, "off")] {
                let rules =
                    vec![rule(vec![condition("a", operator, values.clone())], variant("on"))];
                let (served, _) = eval(config(rules, variant("off")), json!({ "a": value }));
                assert_eq!(served.as_deref(), Some(expected), "{value} {operator:?} {values}");
            }
        }
    }

    #[test]
    fn only_complete_times_are_compared() {
        for (value, before, after) in [
            ("2027-01-31T13:59:59.999Z", true, false),
            ("2027-01-31T14:00:00Z", false, true),
            ("2027-01-31T14:00:00.5+00:00", false, true),
            ("2027-01-31", true, false),
            ("2027-02-01", false, true),
            ("2027-01-31T14:00+00:00", false, false),
            ("2027-01-31T14:00Z", false, false),
            ("YYYY-MM-DD", false, false),
            ("0000-00-00", false, false),
            ("2026-99-99", false, false),
            ("2026-12-24T24:00:00Z", false, false),
            ("2026-12-24T10:60:00Z", false, false),
            ("2026-1a-01", false, false),
            ("2028-01-31T14:00:00+02:00", false, false),
            ("2028-01", false, false),
            ("2028", false, false),
            ("soon-ish", false, false),
            ("abcd-ef-gh", false, false),
            ("", false, false),
        ] {
            for (operator, expected) in [(Operator::Before, before), (Operator::After, after)] {
                let when = vec![condition("a", operator, json!(["2027-01-31T14:00:00Z"]))];
                let config = config(vec![rule(when, variant("on"))], variant("off"));
                let served = eval(config, json!({ "a": value })).0;
                assert_eq!(served.as_deref() == Some("on"), expected, "{operator:?} {value}");
            }
        }
        assert_eq!(utc(&json!("2027-01-31T14:00:00+02:00")), Some(20_270_131_120_000));
        assert_eq!(utc(&json!("9999-12-31T23:59:59-05:00")), None);
    }

    #[test]
    fn states_and_reasons() {
        let mut c = config(vec![], variant("on"));
        assert_eq!(eval(c.clone(), json!({})), (Some("on".into()), "STATIC"));
        c.enabled = false;
        assert_eq!(eval(c.clone(), json!({})), (None, "DISABLED"));
        c.off_variant = Some("off".into());
        assert_eq!(eval(c, json!({})), (Some("off".into()), "STATIC"));
        let c = config(vec![], half());
        assert_eq!(eval(c.clone(), json!({"targetingKey": "u"})).1, "SPLIT");
        assert_eq!(eval(c, json!({})), (Some("on".into()), "DEFAULT"));
    }

    #[test]
    fn segments_and_experiment_eligibility() {
        let in_segment = condition("", Operator::InSegment, json!(["beta-testers"]));
        let content =
            compile(&source(config(vec![rule(vec![in_segment], variant("on"))], half()))).unwrap();
        let rule = biatec_engine::Condition::parse(&content.experiments[0].eligibility).unwrap();
        assert!(!rule.matches("f", &json!({"email": "a@beta.io"}), 0, &mut 1_000));
        assert!(rule.matches("f", &json!({"email": "a@other.io"}), 0, &mut 1_000));
        assert!(observable(&content).to_string().contains("segment_beta_testers"));
    }

    #[test]
    fn a_running_experiment_is_marked_for_in_process_providers_only() {
        use biatec_engine::{EXPOSURE_MARKER, FlagSet};
        let mut source = source(config(vec![], half()));
        let marked = |content: &SnapshotContent| {
            let document: Value = serde_json::from_str(&content.flag_configuration).unwrap();
            document["flags"]["f"]["metadata"][EXPOSURE_MARKER] == true
        };
        let content = compile(&source).unwrap();
        assert!(marked(&content));
        // Applications and the edge do not see it, so starting an experiment is
        // no change for them.
        let flags = FlagSet::load(&content.flag_configuration).unwrap();
        let answer = flags.evaluate("f", &json!({"targetingKey": "u"}), 0).unwrap();
        assert!(!answer.metadata.contains_key(EXPOSURE_MARKER));
        assert!(!observable(&content).to_string().contains(EXPOSURE_MARKER));
        assert!(observable(&content)["flags"]["f"].get("metadata").is_none());

        source.experiments.clear();
        assert!(!marked(&compile(&source).unwrap()));
        source.experiments.push(RunningExperiment {
            id: "1".into(),
            key: "e".into(),
            flag: "f".into(),
        });
        source.flags[0].config.enabled = false;
        assert!(!marked(&compile(&source).unwrap()), "a disabled flag has no metadata");
        source.flags[0].metadata.insert(EXPOSURE_MARKER.into(), json!(true));
        assert!(compile(&source).is_ok(), "validated when people write it");
        assert!(validate_metadata(&source.flags[0].metadata).is_err());
    }

    #[test]
    fn mistakes_are_rejected() {
        let one = |values| vec![condition("a", Operator::GreaterThan, values)];
        let short = Serve::Split {
            split: vec![Weighted { variant: "on".into(), weight: 99_999 }],
            bucket_by: None,
        };
        let unknown = condition("", Operator::InSegment, json!(["nobody"]));
        let mut broken = config(vec![], variant("on"));
        broken.custom = Some(json!({"exec": []}));
        let cases = [
            (config(vec![], variant("nope")), "does not exist"),
            (config(vec![], short), "add up to 99999"),
            (config(vec![rule(vec![], variant("on"))], variant("on")), "at least one condition"),
            (config(vec![rule(one(json!(["x"])), variant("on"))], variant("on")), "not a number"),
            (
                config(
                    vec![rule(
                        vec![condition("a", Operator::Before, json!(["31.1.2027"]))],
                        variant("on"),
                    )],
                    variant("on"),
                ),
                "'31.1.2027' is not a time",
            ),
            (
                config(vec![rule(vec![unknown], variant("on"))], variant("on")),
                "'nobody' was not found",
            ),
            (broken, "unknown operator"),
        ];
        for (config, message) in cases {
            let error = compile(&source(config)).unwrap_err().to_string();
            assert!(error.contains(message), "{error}");
        }
    }

    #[test]
    fn metadata_is_checked_and_published() {
        let check = |value: Value| validate_metadata(&serde_json::from_value(value).unwrap());
        assert_eq!(check(json!({"team": "pay", "sla": 1.5, "critical": true})), Ok(()));
        assert!(matches!(check(json!({"a": [1]})), Err(Message::MetadataValue { .. })));
        assert!(matches!(check(json!({"a": null})), Err(Message::MetadataValue { .. })));
        assert!(matches!(check(json!({"revision": 1})), Err(Message::MetadataReserved { .. })));
        assert_eq!(check(json!({"": 1})), Err(Message::MetadataLimits));
        assert_eq!(check(json!({"a": "ж".repeat(1_000)})), Ok(()));
        assert_eq!(check(json!({"a": "x".repeat(1_001)})), Err(Message::MetadataLimits));
        assert_eq!(check(json!({"a": "\0"})), Err(Message::MetadataLimits));
        let many: BTreeMap<_, _> = (0..51).map(|i| (i.to_string(), json!(i))).collect();
        assert_eq!(validate_metadata(&many), Err(Message::MetadataLimits));

        let mut source = source(config(vec![], variant("on")));
        source.flags[0].metadata = [("team".into(), json!("pay"))].into();
        let content = compile(&source).unwrap();
        let flags = FlagSet::parse(&content.flag_configuration).unwrap();
        let expected = json!({"flagSetId": "shop", "team": "pay"});
        assert_eq!(json!(flags.evaluate("f", &json!({}), 0).unwrap().metadata), expected);

        source.flags[0].config.enabled = false;
        let content = compile(&source).unwrap();
        assert!(!content.flag_configuration.contains("team"), "disabled flags are not observable");
    }

    #[test]
    fn observable_ignores_disabled_flags_only() {
        let mut c = config(vec![], variant("on"));
        c.enabled = false;
        let mut before = source(c);
        let baseline = observable(&compile(&before).unwrap());
        before.flags[0].variants.insert("extra".into(), json!(true));
        assert_eq!(observable(&compile(&before).unwrap()), baseline);
        before.flags[0].config.off_variant = Some("off".into());
        assert_ne!(observable(&compile(&before).unwrap()), baseline);
    }

    #[test]
    fn long_names_of_attributes_count_for_every_value() {
        let matcher = |attribute: &str, operator, values: usize| Matcher {
            mode: MatchMode::All,
            conditions: vec![Condition {
                attribute: attribute.into(),
                operator,
                values: vec![json!(1); values],
            }],
        };
        // Small to send, but gigabytes as a rule.
        let long = "a".repeat(60_000);
        assert!(fits([&matcher(&long, Operator::GreaterThan, 30_000)]).is_err());
        assert!(fits([&matcher(&long, Operator::Contains, 100)]).is_err());
        assert!(fits([&matcher(&long, Operator::OneOf, 100)]).is_ok());
        assert!(fits([&matcher("country", Operator::GreaterThan, 10_000)]).is_ok());
    }
}
