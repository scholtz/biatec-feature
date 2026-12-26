//! Filters and paths, section 3.4.2.2 and 3.5.2 of RFC 7644.

use std::cmp::Ordering;

use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::schema::{Attribute, Place, Schema, Type};
use super::{Kind, Problem, Result};

/// Brackets and negations in each other. Every level needs some of the stack.
const DEEPEST: usize = 20;
/// Conditions in one filter, which also need some of the stack.
const MOST: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operator {
    Equal,
    NotEqual,
    Contains,
    StartsWith,
    EndsWith,
    Greater,
    GreaterOrEqual,
    Less,
    LessOrEqual,
}

/// `None` for an attribute that this product does not have, and that has no value.
type Field = Option<(&'static Attribute, Option<&'static Attribute>)>;

#[derive(Debug, Clone, PartialEq)]
pub enum Filter {
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
    Not(Box<Self>),
    Present(Field),
    Compare(Field, Operator, Value),
    /// One value of the list fulfils all of it.
    Within(Option<&'static Attribute>, Box<Self>),
}

/// The target of a change.
#[derive(Debug, Clone, PartialEq)]
pub struct Path {
    pub attribute: &'static Attribute,
    pub filter: Option<Filter>,
    pub sub: Option<&'static Attribute>,
}

/// Where names are looked up: in a resource, or in the values of one attribute.
#[derive(Clone, Copy)]
enum Scope<'a> {
    Resource(&'a Schema),
    Values(Option<&'static Attribute>),
}

impl Scope<'_> {
    fn field(self, name: &str) -> Field {
        match self {
            Self::Resource(schema) => match schema.place(name) {
                Place::Known { attribute, sub } => Some((attribute, sub)),
                Place::Foreign | Place::Unknown => None,
            },
            Self::Values(attribute) => Some((attribute?.part(name)?, None)),
        }
    }
}

struct Parser<'a> {
    text: &'a str,
    at: usize,
    kind: Kind,
    conditions: usize,
}

impl<'a> Parser<'a> {
    fn new(text: &'a str, kind: Kind) -> Self {
        Self { text, at: 0, kind, conditions: 0 }
    }

    fn wrong(&self, expected: &str) -> Problem {
        let position = self.text[..self.at].chars().count() + 1;
        Problem::new(self.kind, format!("expected {expected} at character {position}"))
    }

    fn rest(&self) -> &'a str {
        &self.text[self.at..]
    }

    fn skip_spaces(&mut self) {
        self.at = self.text.len() - self.rest().trim_start().len();
    }

    fn take(&mut self, sign: char) -> bool {
        self.skip_spaces();
        let found = self.rest().starts_with(sign);
        self.at += if found { sign.len_utf8() } else { 0 };
        found
    }

    fn expect(&mut self, sign: char) -> Result<()> {
        if self.take(sign) { Ok(()) } else { Err(self.wrong(&format!("'{sign}'"))) }
    }

    /// The next name or operator, without moving on.
    fn word(&mut self) -> &'a str {
        self.skip_spaces();
        let rest = self.rest();
        let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || "-_.:$".contains(c)));
        &rest[..end.unwrap_or(rest.len())]
    }

    fn keyword(&mut self, keyword: &str) -> bool {
        let found = self.word().eq_ignore_ascii_case(keyword);
        self.at += if found { keyword.len() } else { 0 };
        found
    }

    fn name(&mut self) -> Result<&'a str> {
        let word = self.word();
        if !word.starts_with(|c: char| c.is_ascii_alphabetic() || c == '$') {
            return Err(self.wrong("the name of an attribute"));
        }
        self.at += word.len();
        Ok(word)
    }

    fn value(&mut self) -> Result<Value> {
        self.skip_spaces();
        // A text ends with its quote, everything else before a space or a bracket.
        if self.rest().starts_with('"') {
            let mut texts = serde_json::Deserializer::from_str(self.rest()).into_iter::<String>();
            let text = texts.next().and_then(Result::ok).ok_or_else(|| self.wrong("a value"))?;
            self.at += texts.byte_offset();
            return Ok(text.into());
        }
        let word = self.word();
        let value = serde_json::from_str(word).map_err(|_| self.wrong("a value"))?;
        self.at += word.len();
        Ok(value)
    }

    fn any(&mut self, scope: Scope<'_>, depth: usize) -> Result<Filter> {
        let mut filter = self.all(scope, depth)?;
        while self.keyword("or") {
            filter = Filter::Or(filter.into(), self.all(scope, depth)?.into());
        }
        Ok(filter)
    }

    fn all(&mut self, scope: Scope<'_>, depth: usize) -> Result<Filter> {
        let mut filter = self.one(scope, depth)?;
        while self.keyword("and") {
            filter = Filter::And(filter.into(), self.one(scope, depth)?.into());
        }
        Ok(filter)
    }

    fn one(&mut self, scope: Scope<'_>, depth: usize) -> Result<Filter> {
        self.conditions += 1;
        if depth == DEEPEST || self.conditions > MOST {
            return Err(self.wrong("the end, as the filter is too long"));
        }
        let negated = self.keyword("not");
        if negated || self.rest().trim_start().starts_with('(') {
            self.expect('(')?;
            let inner = self.any(scope, depth + 1)?;
            self.expect(')')?;
            return Ok(if negated { Filter::Not(inner.into()) } else { inner });
        }
        let name = self.name()?;
        let field = scope.field(name);
        if matches!(scope, Scope::Resource(_)) && self.take('[') {
            let list = field.map(|(attribute, _)| attribute);
            let inner = self.any(Scope::Values(list), depth + 1)?;
            self.expect(']')?;
            // Not in the standard, but Entra ID writes `emails[type eq "work"].value eq "a"`.
            let inner = match self.rest().starts_with('.') {
                true => {
                    self.at += 1;
                    let part = Scope::Values(list).field(self.name()?);
                    Filter::And(inner.into(), self.condition(part)?.into())
                }
                false => inner,
            };
            return Ok(Filter::Within(list, inner.into()));
        }
        self.condition(field)
    }

    /// What comes after the name.
    fn condition(&mut self, field: Field) -> Result<Filter> {
        self.word();
        let start = self.at;
        let operator = match self.word().to_ascii_lowercase().as_str() {
            "pr" => {
                self.at += 2;
                return Ok(Filter::Present(field));
            }
            "eq" => Operator::Equal,
            "ne" => Operator::NotEqual,
            "co" => Operator::Contains,
            "sw" => Operator::StartsWith,
            "ew" => Operator::EndsWith,
            "gt" => Operator::Greater,
            "ge" => Operator::GreaterOrEqual,
            "lt" => Operator::Less,
            "le" => Operator::LessOrEqual,
            _ => return Err(self.wrong("an operator")),
        };
        self.at += 2;
        let value = self.value()?;
        let fits = match operator {
            Operator::Equal | Operator::NotEqual => true,
            Operator::Contains | Operator::StartsWith | Operator::EndsWith => value.is_string(),
            _ => value.is_string() || value.is_number(),
        };
        if !fits {
            self.at = start;
            return Err(self.wrong("an operator that fits the value"));
        }
        Ok(Filter::Compare(field, operator, value))
    }

    fn end(&mut self) -> Result<()> {
        self.skip_spaces();
        if self.rest().is_empty() { Ok(()) } else { Err(self.wrong("the end")) }
    }
}

impl Filter {
    pub fn parse(schema: &Schema, text: &str) -> Result<Self> {
        let mut parser = Parser::new(text, Kind::InvalidFilter);
        let filter = parser.any(Scope::Resource(schema), 0)?;
        parser.end()?;
        Ok(filter)
    }

    pub fn matches(&self, resource: &Value) -> bool {
        match self {
            Self::And(a, b) => a.matches(resource) && b.matches(resource),
            Self::Or(a, b) => a.matches(resource) || b.matches(resource),
            Self::Not(inner) => !inner.matches(resource),
            Self::Present(field) => !values(*field, resource).is_empty(),
            Self::Compare(field, operator, wanted) => {
                let found = values(*field, resource);
                let is = |operator| found.iter().any(|(a, v)| compare(a, operator, v, wanted));
                match (operator, wanted) {
                    (Operator::Equal, Value::Null) => found.is_empty(),
                    (Operator::NotEqual, Value::Null) => !found.is_empty(),
                    (Operator::NotEqual, _) => !is(Operator::Equal),
                    (operator, _) => is(*operator),
                }
            }
            Self::Within(attribute, inner) => {
                let list = attribute.and_then(|attribute| resource.get(attribute.name));
                each(list).iter().any(|value| inner.matches(value))
            }
        }
    }

    /// Texts that the attributes with these names have to be equal to, so that the database can
    /// look for them.
    pub fn equal_to(&self, name: &str) -> Option<&str> {
        match self {
            Self::And(a, b) => a.equal_to(name).or_else(|| b.equal_to(name)),
            Self::Compare(Some((attribute, None)), Operator::Equal, Value::String(text))
                if attribute.name == name =>
            {
                Some(text)
            }
            _ => None,
        }
    }

    /// The value that the list with this name has to contain. It is an error when the filter says
    /// anything else about the list, which the resource does not show.
    pub fn contains(&self, name: &str) -> Result<Option<&str>> {
        let wanted = self.contained(name);
        match self.mentions(name) == usize::from(wanted.is_some()) {
            true => Ok(wanted),
            false => {
                let detail = format!("'{name}' can only be compared once, with 'eq' and an id");
                Err(Problem::new(Kind::InvalidFilter, detail))
            }
        }
    }

    fn mentions(&self, name: &str) -> usize {
        match self {
            Self::And(a, b) | Self::Or(a, b) => a.mentions(name) + b.mentions(name),
            Self::Not(inner) => inner.mentions(name),
            Self::Present(field) | Self::Compare(field, ..) => {
                field.is_some_and(|(attribute, _)| attribute.name == name).into()
            }
            Self::Within(attribute, _) => attribute.is_some_and(|a| a.name == name).into(),
        }
    }

    fn contained(&self, name: &str) -> Option<&str> {
        let is_value = |part: &Attribute| part.name == "value";
        match self {
            Self::And(a, b) => a.contained(name).or_else(|| b.contained(name)),
            Self::Compare(Some((attribute, part)), Operator::Equal, Value::String(id))
                if attribute.name == name && part.is_none_or(is_value) =>
            {
                Some(id)
            }
            Self::Within(Some(attribute), inner) if attribute.name == name => match &**inner {
                Self::Compare(Some((part, None)), Operator::Equal, Value::String(id))
                    if is_value(part) =>
                {
                    Some(id)
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// The values that this names one by one, when it does nothing else: for removing
    /// `members[value eq "a" or value eq "b"]`.
    pub fn named(&self) -> Option<Vec<&str>> {
        match self {
            Self::Or(a, b) => Some([a.named()?, b.named()?].concat()),
            Self::Compare(Some((part, None)), Operator::Equal, Value::String(id))
                if part.name == "value" =>
            {
                Some(vec![id])
            }
            _ => None,
        }
    }

    /// The parts that a value needs, so that this matches it: for adding `emails[type eq "work"]`.
    pub fn example(&self, value: &mut serde_json::Map<String, Value>) -> bool {
        match self {
            Self::And(a, b) => a.example(value) && b.example(value),
            Self::Compare(Some((attribute, None)), Operator::Equal, wanted) => {
                match attribute.read_one(wanted) {
                    Ok(Some(wanted)) => {
                        value.insert(attribute.name.into(), wanted);
                        true
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }
}

/// One value, or those of a list.
fn each(value: Option<&Value>) -> &[Value] {
    match value {
        None | Some(Value::Null) => &[],
        Some(Value::Array(values)) => values,
        Some(one) => std::slice::from_ref(one),
    }
}

/// `emails` alone stands for `emails.value`.
fn values(field: Field, resource: &Value) -> Vec<(&'static Attribute, &Value)> {
    let Some((attribute, sub)) = field else { return vec![] };
    let found = each(resource.get(attribute.name));
    let sub = sub.or_else(|| attribute.part("value"));
    match sub {
        None => found.iter().map(|value| (attribute, value)).collect(),
        Some(sub) => {
            found.iter().flat_map(|value| each(value.get(sub.name))).map(|v| (sub, v)).collect()
        }
    }
}

fn compare(attribute: &Attribute, operator: Operator, found: &Value, wanted: &Value) -> bool {
    let (Value::String(found), Value::String(wanted)) = (found, wanted) else {
        // A provider may write `active eq "true"`.
        let wanted = attribute.read_one(wanted).ok().flatten();
        return operator == Operator::Equal && wanted.as_ref() == Some(found);
    };
    let time = |text: &str| OffsetDateTime::parse(text, &Rfc3339).ok();
    let order = match attribute.kind {
        Type::Time => match (time(found), time(wanted)) {
            (Some(found), Some(wanted)) => found.cmp(&wanted),
            _ => return false,
        },
        _ if attribute.exact => found.cmp(wanted),
        // Unique names are the same without the spaces around them.
        _ if attribute.unique => found.trim().to_lowercase().cmp(&wanted.trim().to_lowercase()),
        _ => found.to_lowercase().cmp(&wanted.to_lowercase()),
    };
    let text = |test: fn(&str, &str) -> bool| match attribute.exact {
        true => test(found, wanted),
        false => test(&found.to_lowercase(), &wanted.to_lowercase()),
    };
    match operator {
        Operator::Equal => order == Ordering::Equal,
        Operator::NotEqual => order != Ordering::Equal,
        Operator::Greater => order == Ordering::Greater,
        Operator::GreaterOrEqual => order != Ordering::Less,
        Operator::Less => order == Ordering::Less,
        Operator::LessOrEqual => order != Ordering::Greater,
        Operator::Contains => text(|found, wanted| found.contains(wanted)),
        Operator::StartsWith => text(|found, wanted| found.starts_with(wanted)),
        Operator::EndsWith => text(|found, wanted| found.ends_with(wanted)),
    }
}

impl Path {
    /// `None` for an attribute of the standard that this product does not have.
    pub fn parse(schema: &Schema, text: &str) -> Result<Option<Self>> {
        let mut parser = Parser::new(text, Kind::InvalidPath);
        let name = parser.name()?;
        let unknown = || Problem::new(Kind::InvalidPath, format!("there is no attribute '{name}'"));
        let place = schema.place(name);
        let (attribute, mut sub) = match place {
            Place::Known { attribute, sub } => (Some(attribute), sub),
            Place::Foreign => (None, None),
            Place::Unknown => return Err(unknown()),
        };
        let mut filter = None;
        if parser.take('[') {
            if sub.is_some() || attribute.is_some_and(|a| !a.many || a.parts().is_empty()) {
                return Err(Problem::new(Kind::InvalidPath, format!("'{name}' is not a list")));
            }
            filter = Some(parser.any(Scope::Values(attribute), 1)?);
            parser.expect(']')?;
            if parser.take('.') {
                let part = parser.name()?;
                sub = attribute.and_then(|attribute| attribute.part(part));
                if sub.is_none() {
                    parser.end()?;
                    return Ok(None);
                }
            }
        }
        parser.end()?;
        Ok(attribute.map(|attribute| Self { attribute, filter, sub }))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::schema::{GROUP, USER};
    use super::*;

    fn eva() -> Value {
        json!({
            "schemas": [USER.id], "id": "A1", "externalId": "Ex", "userName": "Eva@example.com",
            "active": true, "name": { "familyName": "Nováková" },
            "emails": [{ "value": "eva@work.com", "type": "work" }, { "value": "eva@home.com" }],
            "meta": { "created": "2026-12-26T10:00:00.5+00:00" },
        })
    }

    #[test]
    fn filters() {
        for (filter, expected) in [
            (r#"userName eq "eva@EXAMPLE.com""#, true),
            (r#"urn:ietf:params:scim:schemas:core:2.0:User:userName EQ "eva@example.com""#, true),
            (r#"userName eq " eva@example.com ""#, true),
            (r#"id eq "a1""#, false),
            (r#"externalId eq "Ex" and active eq true"#, true),
            (r#"active eq "True""#, true),
            (r#"active ne true"#, false),
            (r#"name.familyName co "NOVÁ""#, true),
            (r#"userName sw "eva" and not (userName ew ".org")"#, true),
            (r#"emails eq "eva@home.com""#, true),
            (r#"emails.type eq "home""#, false),
            (r#"emails[type eq "work" and value co "home"]"#, false),
            (r#"emails[type eq "work" and value co "work"]"#, true),
            (r#"emails[not (type pr)]"#, true),
            (r#"emails[type eq "work"].value co "work""#, true),
            (r#"emails[type eq "work"].value co "home" or active eq null"#, false),
            (r#"emails[type eq "work"].value pr and userName pr"#, true),
            (r#"emails[type eq "work"].unknown pr"#, false),
            (r#"displayName pr"#, false),
            (r#"displayName eq null"#, true),
            (r#"displayName ne "x""#, true),
            (r#"title pr or phoneNumbers[type eq "work"]"#, false),
            (r#"title pr or userName pr and active eq true"#, true),
            (r#"(title pr or userName pr) and active eq false"#, false),
            ("(active eq true) and not (active eq false)", true),
            (r#"emails[primary eq true] or displayName eq null"#, true),
            (r#"meta.created gt "2026-12-26T09:00:00Z""#, true),
            (r#"meta.created lt "2026-12-26T10:30:00+01:00""#, false),
            (r#"meta.created ge "yesterday""#, false),
            (r#"userName gt "e" and userName le "f""#, true),
            (r#"schemas eq "urn:ietf:params:scim:schemas:core:2.0:User""#, true),
            (r#"displayName eq "a \" or ) b""#, false),
        ] {
            let parsed = Filter::parse(&USER, filter).unwrap_or_else(|e| panic!("{filter}: {e:?}"));
            assert_eq!(parsed.matches(&eva()), expected, "{filter}");
        }
    }

    #[test]
    fn members_in_a_filter() {
        let contains = |filter: &str| {
            let filter = Filter::parse(&GROUP, filter).unwrap();
            filter.contains("members").map(|id| id.map(str::to_owned)).map_err(|e| e.kind)
        };
        for (filter, expected) in [
            (r#"displayName eq "x""#, Ok(None)),
            (r#"members eq "a""#, Ok(Some("a"))),
            (r#"id eq "g" and members.value eq "a""#, Ok(Some("a"))),
            (r#"members[value eq "a"]"#, Ok(Some("a"))),
            ("members pr", Err(Kind::InvalidFilter)),
            (r#"members ne "a""#, Err(Kind::InvalidFilter)),
            (r#"not (members eq "a")"#, Err(Kind::InvalidFilter)),
            (r#"members eq "a" or displayName pr"#, Err(Kind::InvalidFilter)),
            (r#"members eq "a" and members eq "b""#, Err(Kind::InvalidFilter)),
            (r#"members[display eq "a"]"#, Err(Kind::InvalidFilter)),
        ] {
            assert_eq!(contains(filter), expected.map(|id| id.map(str::to_owned)), "{filter}");
        }
    }

    #[test]
    fn filters_with_mistakes() {
        let deep = format!("{}active eq true{}", "(".repeat(50), ")".repeat(50));
        let long = format!("active eq true{}", " or active pr".repeat(100_000));
        for filter in [
            "",
            "userName",
            "userName is \"x\"",
            "userName eq",
            "userName eq x",
            "userName eq \"x",
            "userName eq \"x\" and",
            "userName eq \"x\" active eq true",
            "(userName pr",
            "userName pr)",
            "not userName pr",
            "active gt true",
            "active co false",
            "emails[type pr",
            "emails[type pr].value",
            "emails[type pr].",
            "emails[type[value pr]]",
            "userName eq {}",
            "é eq 1",
            &deep,
            &long,
        ] {
            let problem = Filter::parse(&USER, filter).expect_err(filter);
            assert_eq!(problem.kind, Kind::InvalidFilter, "{filter}");
        }
        let most = format!("active eq true{}", " and active pr".repeat(MOST - 1));
        assert!(Filter::parse(&USER, &most).unwrap().matches(&eva()));
        let problem = Filter::parse(&USER, "name.familyName co \"á\" x").unwrap_err();
        assert_eq!(problem.detail, "expected the end at character 24");
    }

    #[test]
    fn what_the_database_can_look_for() {
        let equal = |filter: &str, name: &str| {
            Filter::parse(&USER, filter).unwrap().equal_to(name).map(str::to_owned)
        };
        assert_eq!(equal(r#"active eq true and userName eq "a""#, "userName").unwrap(), "a");
        assert_eq!(equal(r#"id eq "a""#, "userName"), None);
        for filter in [r#"userName eq "a" or active eq true"#, r#"not (userName eq "a")"#] {
            assert_eq!(equal(filter, "userName"), None, "{filter}");
        }
    }

    #[test]
    fn paths() {
        let parse = |text: &str| Path::parse(&USER, text);
        let path = parse(r#"emails[type eq "work"].value"#).unwrap().unwrap();
        assert_eq!((path.attribute.name, path.sub.unwrap().name), ("emails", "value"));
        assert!(path.filter.is_some());
        let path = parse("Name.GivenName").unwrap().unwrap();
        assert_eq!((path.attribute.name, path.sub.unwrap().name), ("name", "givenName"));
        for foreign in [
            "title",
            r#"phoneNumbers[type eq "work"].value"#,
            r#"emails[type eq "work"].display"#,
            "urn:ietf:params:scim:schemas:extension:enterprise:2.0:User:department",
        ] {
            assert_eq!(parse(foreign).unwrap(), None, "{foreign}");
        }
        for wrong in
            ["", "activ", "emails[", "emails[type]", "active[value pr]", "emails value", "."]
        {
            assert_eq!(parse(wrong).unwrap_err().kind, Kind::InvalidPath, "{wrong}");
        }
    }
}
