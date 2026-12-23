//! Runs the public flagd evaluator conformance suite.
//!
//! The suite has no licence file, so it is downloaded instead of vendored:
//! `node scripts/fetch-conformance.mjs`. Without it the test fails, so that a
//! missing download cannot look like success.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use biatec_engine::{FlagSet, Reason};
use serde_json::{Map, Value, json};

/// Expected values of superseded bucketing algorithms. flagd hashes the CBOR
/// encoding since October 2026 and the suite has no examples for it yet.
/// `tests/bucketing.rs` covers the current algorithm.
const EXCLUDED_TAGS: &[&str] = &["@fractional-v1", "@fractional-v2"];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.conformance/evaluator")
}

fn load(name: &str) -> FlagSet {
    let text = fs::read_to_string(root().join("flags").join(name))
        .expect("conformance suite is missing, run: node scripts/fetch-conformance.mjs");
    FlagSet::load(&text).unwrap()
}

fn typed(kind: &str, text: &str) -> Value {
    let text = text.replace("\\\"", "\"");
    match kind {
        "Boolean" => json!(text == "true"),
        "Integer" => json!(text.parse::<i64>().unwrap()),
        "Float" => json!(text.parse::<f64>().unwrap()),
        "Object" => serde_json::from_str(&text).unwrap(),
        _ => json!(text),
    }
}

fn has_type(kind: &str, value: &Value) -> bool {
    match kind {
        "Boolean" => value.is_boolean(),
        "Integer" | "Float" => value.is_number(),
        "Object" => value.is_object(),
        _ => value.is_string(),
    }
}

/// Quoted arguments of a step. Escaped quotes belong to the argument.
fn quoted(step: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current: Option<String> = None;
    let mut previous = ' ';
    for c in step.chars() {
        match (&mut current, c) {
            (None, '"') => current = Some(String::new()),
            (Some(_), '"') if previous != '\\' => out.extend(current.take()),
            (Some(s), c) => s.push(c),
            _ => {}
        }
        previous = c;
    }
    out
}

fn cells(line: &str) -> Vec<String> {
    line.trim().trim_matches('|').split('|').map(|c| c.trim().to_owned()).collect()
}

#[derive(Default)]
struct World {
    kind: String,
    key: String,
    default: Value,
    context: Map<String, Value>,
    value: Value,
    reason: String,
    error: String,
    metadata: Map<String, Value>,
}

impl World {
    fn step(&mut self, flags: &FlagSet, step: &str, table: &[Vec<String>]) -> Result<(), String> {
        let args = quoted(step);
        let check = |name: &str, actual: Value, expected: Value| {
            let equal = match (actual.as_f64(), expected.as_f64()) {
                (Some(a), Some(b)) => a == b,
                _ => actual == expected,
            };
            if equal { Ok(()) } else { Err(format!("{name}: expected {expected}, got {actual}")) }
        };
        if step == "an evaluator" {
        } else if step.contains("-flag with key") {
            let kind = step.split("-flag with key").next().unwrap();
            self.kind = kind.trim_start_matches("a ").to_owned();
            self.key = args[0].clone();
            self.default = typed(&self.kind, &args[1]);
        } else if step.starts_with("a context containing a key") {
            self.context.insert(args[0].clone(), typed(&args[1], &args[2]));
        } else if step.starts_with("a context containing a nested property") {
            self.context.insert(args[0].clone(), json!({ args[1].clone(): args[2].clone() }));
        } else if step.starts_with("a context containing a targeting key") {
            self.context.insert("targetingKey".into(), json!(args[0]));
        } else if step == "the flag was evaluated with details" {
            let context = Value::Object(self.context.clone());
            match flags.evaluate(&self.key, &context, 1_700_000_000) {
                Ok(e) => {
                    self.value = e.value.cloned().unwrap_or_else(|| self.default.clone());
                    self.reason = e.reason.as_str().into();
                    self.metadata = e.metadata.clone();
                    if e.reason != Reason::Disabled && !has_type(&self.kind, &self.value) {
                        self.error = "TYPE_MISMATCH".into();
                    }
                }
                Err(e) => {
                    self.value = self.default.clone();
                    self.reason = "ERROR".into();
                    self.error = e.code().into();
                }
            }
        } else if step.starts_with("the resolved details value should be") {
            check("value", self.value.clone(), typed(&self.kind, &args[0]))?;
        } else if step.starts_with("the reason should be") {
            check("reason", json!(self.reason), json!(args[0]))?;
        } else if step.starts_with("the error-code should be") {
            check("error", json!(self.error), json!(args[0]))?;
        } else if step == "the resolved metadata is empty" {
            check("metadata", json!(self.metadata), json!({}))?;
        } else if step == "the resolved metadata should contain" {
            for row in &table[1..] {
                check(&row[0], self.metadata[&row[0]].clone(), typed(&row[1], &row[2]))?;
            }
        } else {
            return Err(format!("unknown step: {step}"));
        }
        Ok(())
    }
}

type Steps = Vec<(String, Vec<Vec<String>>)>;

#[derive(Default)]
struct Scenario {
    name: String,
    skip: bool,
    steps: Steps,
    examples: Vec<HashMap<String, String>>,
    outline: bool,
}

fn parse(text: &str) -> (Steps, Vec<Scenario>) {
    let mut background = Steps::new();
    let mut scenarios: Vec<Scenario> = Vec::new();
    let (mut in_background, mut in_examples, mut skip) = (false, false, false);
    let mut header: Option<Vec<String>> = None;
    let mut tags: Vec<String> = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let excluded = |tags: &mut Vec<String>| {
            std::mem::take(tags).iter().any(|t| EXCLUDED_TAGS.contains(&t.as_str()))
        };
        if line.starts_with('@') {
            tags.extend(line.split_whitespace().map(str::to_owned));
        } else if line.starts_with("Feature:") {
            tags.clear();
        } else if line.starts_with("Background:") {
            in_background = true;
        } else if line.starts_with("Scenario") {
            (in_background, in_examples) = (false, false);
            scenarios.push(Scenario {
                name: line.to_owned(),
                skip: excluded(&mut tags),
                outline: line.starts_with("Scenario Outline"),
                ..Default::default()
            });
        } else if line.starts_with("Examples:") {
            in_examples = true;
            header = None;
            skip = excluded(&mut tags);
        } else if line.starts_with('|') {
            let row = cells(line);
            if in_examples {
                match &header {
                    None => header = Some(row),
                    Some(h) if !skip => {
                        let example = h.iter().cloned().zip(row).collect();
                        scenarios.last_mut().unwrap().examples.push(example);
                    }
                    Some(_) => {}
                }
            } else {
                let steps = &mut scenarios.last_mut().unwrap().steps;
                steps.last_mut().unwrap().1.push(row);
            }
        } else if let Some((word, step)) = line.split_once(' ')
            && ["Given", "When", "Then", "And", "But"].contains(&word)
        {
            let steps = match scenarios.last_mut() {
                Some(s) if !in_background => &mut s.steps,
                _ => &mut background,
            };
            steps.push((step.to_owned(), vec![]));
        }
    }
    (background, scenarios)
}

#[test]
fn flagd_evaluator_suite() {
    let operators = load("jsonlogic-operators-flags.json");
    let general = load("testkit-flags.json");
    let (mut run, mut failures) = (0, Vec::new());
    for file in fs::read_dir(root().join("gherkin")).unwrap() {
        let path = file.unwrap().path();
        let flags = match path.ends_with("jsonlogic-operators.feature") {
            true => &operators,
            false => &general,
        };
        let (background, scenarios) = parse(&fs::read_to_string(&path).unwrap());
        for scenario in scenarios.into_iter().filter(|s| !s.skip) {
            let examples = match scenario.outline {
                true => scenario.examples,
                false => vec![HashMap::new()],
            };
            for example in examples {
                run += 1;
                let mut world = World::default();
                for (step, table) in background.iter().chain(&scenario.steps) {
                    let step = example
                        .iter()
                        .fold(step.clone(), |s, (k, v)| s.replace(&format!("<{k}>"), v));
                    if let Err(e) = world.step(flags, &step, table) {
                        let file = path.file_name().unwrap().to_string_lossy();
                        failures.push(format!("{file} {} {example:?}\n    {e}", scenario.name));
                        break;
                    }
                }
            }
        }
    }
    println!("{run} conformance examples");
    assert!(run > 140, "only {run} examples were found");
    assert!(failures.is_empty(), "{} of {run} failed:\n{}", failures.len(), failures.join("\n"));
}
