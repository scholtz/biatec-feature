//! Changes of a part of a resource, section 3.5.2 of RFC 7644.

use std::collections::{BTreeSet, HashSet};

use serde_json::Value;
use uuid::Uuid;

use super::filter::Path;
use super::schema::{Attribute, Document, Schema, is_empty};
use super::{Kind, Problem, Result};

/// Changes in one request. They happen while others wait.
const MOST_OPERATIONS: usize = 1000;

const MESSAGE: &str = "urn:ietf:params:scim:api:messages:2.0:PatchOp";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Operation {
    Add,
    Replace,
    Remove,
}

/// The resource after the changes, and what happens to values that are kept apart from it.
#[derive(Debug, Clone, PartialEq)]
pub struct Patched {
    pub document: Document,
    pub apart: Members,
}

/// Changes of the members of a group.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Members {
    /// First remove all that there are.
    pub replace: bool,
    pub add: BTreeSet<String>,
    pub remove: BTreeSet<String>,
}

impl Members {
    pub fn exactly(members: BTreeSet<String>) -> Self {
        Self { replace: true, add: members, remove: BTreeSet::new() }
    }

    fn change(&mut self, operation: Operation, path: &Path, value: Option<&Value>) -> Result<()> {
        let value = value.filter(|value| !value.is_null());
        let given = value.map(|value| ids(path, value)).transpose();
        let named = match &path.filter {
            None => None,
            Some(filter) => {
                let named = filter.named().ok_or_else(|| {
                    let detail = "only values can be compared here, with 'eq' and 'or'";
                    Problem::new(Kind::InvalidPath, detail)
                })?;
                Some(named.into_iter().map(same_id).collect())
            }
        };
        match (operation, named) {
            (Operation::Remove, Some(named)) => {
                self.remove_all(named);
            }
            (Operation::Remove, None) => match given? {
                Some(listed) => self.remove_all(listed),
                None => *self = Self::exactly(BTreeSet::new()),
            },
            (_, Some(_)) => {
                let detail = "a member can be added or removed, and nothing else";
                return Err(Problem::new(Kind::NoTarget, detail));
            }
            (Operation::Replace, None) => *self = Self::exactly(given?.unwrap_or_default()),
            (Operation::Add, None) => {
                for id in given?.unwrap_or_default() {
                    self.remove.remove(&id);
                    self.add.insert(id);
                }
            }
        }
        Ok(())
    }

    fn remove_all(&mut self, ids: BTreeSet<String>) {
        for id in ids {
            self.add.remove(&id);
            self.remove.insert(id);
        }
    }
}

/// Ids can be written in several ways, and are compared as texts here.
fn same_id(id: &str) -> String {
    id.parse::<Uuid>().map_or_else(|_| id.to_owned(), |id| id.to_string())
}

/// Those in a value of the attribute, or of its part `value`. A member without an id is an error:
/// if it was left out, the others would seem to be all.
fn ids(path: &Path, value: &Value) -> Result<BTreeSet<String>> {
    let given = match value {
        Value::Array(values) => values.as_slice(),
        one => std::slice::from_ref(one),
    };
    let id = |given: &Value| {
        let read = match path.sub {
            Some(sub) => sub.read_one(given)?,
            None => path.attribute.read_one(given)?.and_then(|read| read.get("value").cloned()),
        };
        let id = read.as_ref().and_then(Value::as_str).filter(|id| !id.is_empty());
        id.map(same_id).ok_or_else(|| {
            let detail = format!("each of the '{}' needs a 'value'", path.attribute.name);
            Problem::new(Kind::InvalidValue, detail)
        })
    };
    given.iter().map(id).collect()
}

/// The members in a whole group. `None` when it says nothing about them.
pub fn members(schema: &Schema, group: &Value) -> Result<Option<BTreeSet<String>>> {
    let Some(attribute) = schema.attributes.iter().find(|a| a.apart) else { return Ok(None) };
    let given = group.as_object().and_then(|group| field(group, attribute.name));
    let path = Path { attribute, filter: None, sub: None };
    given.filter(|given| !given.is_null()).map(|given| ids(&path, given)).transpose()
}

fn field<'a>(object: &'a Document, name: &str) -> Option<&'a Value> {
    object.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value)
}

fn syntax(detail: &str) -> Problem {
    Problem::new(Kind::InvalidSyntax, detail)
}

/// Returns the resource with all of the changes. One that is wrong refuses them all.
pub fn apply(schema: &Schema, before: &Document, message: &Value) -> Result<Patched> {
    let message = message.as_object().ok_or_else(|| syntax("the body has to be an object"))?;
    let schemas = field(message, "schemas").and_then(Value::as_array);
    let named = |id: &Value| id.as_str().is_some_and(|id| id.eq_ignore_ascii_case(MESSAGE));
    if schemas.is_some_and(|ids| !ids.iter().any(named)) {
        return Err(syntax("'schemas' has to name PatchOp"));
    }
    let operations = field(message, "Operations").and_then(Value::as_array);
    let operations = operations.filter(|operations| !operations.is_empty());
    if operations.is_some_and(|operations| operations.len() > MOST_OPERATIONS) {
        let detail = format!("a request can have {MOST_OPERATIONS} operations");
        return Err(Problem::new(Kind::InvalidValue, detail));
    }
    let mut after = Patched { document: before.clone(), apart: Members::default() };
    for change in operations.ok_or_else(|| syntax("'Operations' has to be a list"))? {
        let change = change.as_object().ok_or_else(|| syntax("an operation is an object"))?;
        // Entra ID sends "Add".
        let operation = field(change, "op").and_then(Value::as_str).map(str::to_lowercase);
        let operation = match operation.as_deref() {
            Some("add") => Operation::Add,
            Some("replace") => Operation::Replace,
            Some("remove") => Operation::Remove,
            _ => return Err(syntax("'op' has to be add, replace or remove")),
        };
        let value = field(change, "value");
        match field(change, "path").filter(|path| !path.is_null()) {
            Some(Value::String(path)) => {
                let Some(path) = Path::parse(schema, path)? else { continue };
                if path.attribute.read_only || path.sub.is_some_and(|sub| sub.read_only) {
                    let detail = format!("'{}' cannot be changed", path.attribute.name);
                    return Err(Problem::new(Kind::Mutability, detail));
                }
                change_at(&mut after, operation, &path, value)?;
            }
            Some(_) => return Err(Problem::new(Kind::InvalidPath, "'path' has to be a text")),
            None if operation == Operation::Remove => {
                return Err(Problem::new(Kind::NoTarget, "'remove' needs a path"));
            }
            None => {
                let values = value.and_then(Value::as_object);
                let values = values.ok_or_else(|| {
                    Problem::new(Kind::InvalidValue, "without a path, 'value' is an object")
                })?;
                // Entra ID writes paths in here too. Like in a whole resource, names that
                // nobody knows and those that cannot be changed are ignored.
                for (name, value) in values {
                    match Path::parse(schema, name) {
                        Ok(Some(path))
                            if !path.attribute.read_only
                                && !path.sub.is_some_and(|sub| sub.read_only) =>
                        {
                            change_at(&mut after, operation, &path, Some(value))?;
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    schema.check(&after.document)?;
    Ok(after)
}

fn no_value(attribute: &Attribute) -> Problem {
    Problem::new(Kind::InvalidValue, format!("a value is missing for '{}'", attribute.name))
}

fn change_at(
    resource: &mut Patched,
    operation: Operation,
    path: &Path,
    value: Option<&Value>,
) -> Result<()> {
    let attribute = path.attribute;
    if operation != Operation::Remove && value.is_none() {
        return Err(no_value(attribute));
    }
    if attribute.apart {
        return resource.apart.change(operation, path, value);
    }
    let resource = &mut resource.document;
    // Without a value there is nothing left, as with `remove`.
    let removes = operation == Operation::Remove || value.is_some_and(is_empty);
    if removes && operation == Operation::Add {
        return Ok(());
    }
    if attribute.many {
        let mut values = match resource.remove(attribute.name) {
            Some(Value::Array(values)) => values,
            _ => vec![],
        };
        match removes {
            // To replace it with nothing is to remove everything.
            true => {
                let listed = value.filter(|_| operation == Operation::Remove);
                remove_values(&mut values, path, listed)?;
            }
            false => set_values(&mut values, operation, path, value.unwrap_or(&Value::Null))?,
        }
        values.retain(|value| !is_empty(value));
        attribute.limit(&values)?;
        if !values.is_empty() {
            resource.insert(attribute.name.into(), values.into());
        }
        return Ok(());
    }
    if removes && path.sub.is_none() {
        if attribute.required {
            let detail = format!("'{}' is required", attribute.name);
            return Err(Problem::new(Kind::Mutability, detail));
        }
        resource.remove(attribute.name);
        return Ok(());
    }
    let mut one = resource.remove(attribute.name).unwrap_or_default();
    match removes {
        true => remove_part(&mut one, path.sub),
        false => set_part(&mut one, attribute, path.sub, value.unwrap_or(&Value::Null))?,
    }
    if !is_empty(&one) {
        resource.insert(attribute.name.into(), one);
    }
    Ok(())
}

fn remove_part(value: &mut Value, sub: Option<&Attribute>) {
    match (value, sub) {
        (Value::Object(fields), Some(sub)) => {
            fields.remove(sub.name);
        }
        (value, _) => *value = Value::Null,
    }
}

/// Changes one value of the attribute. Other parts of it stay as they are.
fn set_part(
    target: &mut Value,
    attribute: &Attribute,
    sub: Option<&Attribute>,
    value: &Value,
) -> Result<()> {
    let new = match sub {
        None => attribute.read_one(value)?,
        Some(sub) => sub
            .read(value)?
            .map(|value| Value::from(Document::from_iter([(sub.name.to_owned(), value)]))),
    };
    // A part without a value is removed.
    if let (Value::Object(fields), None, Value::Object(given)) = (&mut *target, sub, value) {
        for name in given.iter().filter(|(_, value)| value.is_null()).map(|(name, _)| name) {
            if let Some(part) = attribute.part(name) {
                fields.remove(part.name);
            }
        }
    }
    match (target, new) {
        (Value::Object(fields), Some(Value::Object(new))) => fields.extend(new),
        (target, Some(new)) => *target = new,
        (_, None) => {}
    }
    Ok(())
}

fn remove_values(values: &mut Vec<Value>, path: &Path, listed: Option<&Value>) -> Result<()> {
    // Entra ID names the members of a group that it removes in `value`.
    // Something that it cannot be is not the same as everything.
    let listed = listed.filter(|value| !value.is_null() && path.filter.is_none());
    let listed = match (listed, path.sub) {
        (Some(listed), None) => Some(path.attribute.read(listed)?.unwrap_or_default()),
        (Some(listed), Some(sub)) => Some(sub.read(listed)?.unwrap_or_default()),
        (None, _) => None,
    };
    // Those with a `value` are known by it.
    let name_of = |value: &Value| value.get("value").unwrap_or(value).clone();
    let whole: HashSet<Value> =
        listed.iter().filter_map(Value::as_array).flatten().map(name_of).collect();
    for value in values {
        let chosen = match (&path.filter, &listed, path.sub) {
            (Some(filter), ..) => filter.matches(value),
            (None, Some(listed), Some(sub)) => value.get(sub.name) == Some(listed),
            (None, Some(_), None) => whole.contains(&name_of(value)),
            (None, None, _) => true,
        };
        if chosen {
            remove_part(value, path.sub);
        }
    }
    Ok(())
}

fn set_values(
    values: &mut Vec<Value>,
    operation: Operation,
    path: &Path,
    value: &Value,
) -> Result<()> {
    let attribute = path.attribute;
    let mut changed = vec![];
    if path.filter.is_none() && path.sub.is_none() {
        if operation == Operation::Replace {
            values.clear();
        }
        let mut new = match attribute.read(value)? {
            Some(Value::Array(new)) => new,
            _ => vec![],
        };
        let known: HashSet<_> = values.iter().collect();
        new.retain(|value| !known.contains(value));
        changed.extend(values.len()..values.len() + new.len());
        values.append(&mut new);
    } else {
        for (index, target) in values.iter_mut().enumerate() {
            if path.filter.as_ref().is_none_or(|filter| filter.matches(target)) {
                // A value that is chosen is replaced as a whole.
                if operation == Operation::Replace && path.sub.is_none() {
                    *target = Value::Null;
                }
                set_part(target, attribute, path.sub, value)?;
                changed.push(index);
            }
        }
        if changed.is_empty() {
            // Entra ID adds `emails[type eq "work"].value` like this.
            let mut new = Document::new();
            let known = path.filter.as_ref().is_none_or(|filter| filter.example(&mut new));
            if !known || (operation == Operation::Replace && path.filter.is_some()) {
                let detail = format!("no value of '{}' matches the path", attribute.name);
                return Err(Problem::new(Kind::NoTarget, detail));
            }
            let mut new = Value::from(new);
            set_part(&mut new, attribute, path.sub, value)?;
            changed.push(values.len());
            values.push(new);
        }
    }
    // A new primary value takes the place of the old one.
    if changed.iter().any(|&index| values[index]["primary"] == true) {
        for (index, value) in values.iter_mut().enumerate() {
            if !changed.contains(&index) && value["primary"] == true {
                value["primary"] = false.into();
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::schema::{GROUP, USER};
    use super::*;

    fn eva() -> Document {
        let eva = json!({
            "userName": "eva", "active": true, "name": { "givenName": "Eva", "familyName": "N" },
            "emails": [{ "value": "a", "type": "work", "primary": true }, { "value": "b" }],
        });
        eva.as_object().unwrap().clone()
    }

    fn patch(operations: Value) -> Result<Value> {
        apply(&USER, &eva(), &json!({ "schemas": [MESSAGE], "Operations": operations }))
            .map(|patched| patched.document.into())
    }

    #[test]
    fn one_change() {
        for (operation, name, expected) in [
            (json!({"op": "Replace", "path": "active", "value": "False"}), "active", json!(false)),
            (json!({"op": "replace", "value": {"active": false}}), "active", json!(false)),
            (json!({"op": "add", "path": "displayName", "value": "E"}), "displayName", json!("E")),
            (
                json!({"op": "Add", "value": {"name.givenName": "X", "title": "y", "id": "z"}}),
                "name",
                json!({"givenName": "X", "familyName": "N"}),
            ),
            (
                json!({"op": "replace", "path": "name", "value": {"givenName": "X"}}),
                "name",
                json!({"givenName": "X", "familyName": "N"}),
            ),
            (
                json!({"op": "replace", "path": "name", "value": {"FamilyName": null}}),
                "name",
                json!({"givenName": "Eva"}),
            ),
            (json!({"op": "remove", "path": "name"}), "name", json!(null)),
            (json!({"op": "remove", "path": "name.givenName"}), "name", json!({"familyName": "N"})),
            (
                json!({"op": "replace", "path": "name.givenName", "value": null}),
                "name",
                json!({"familyName": "N"}),
            ),
            (
                json!({"op": "add", "path": "emails", "value": [{"value": "b"}, {"value": "c"}]}),
                "emails",
                json!([{"value": "a", "type": "work", "primary": true}, {"value": "b"},
                    {"value": "c"}]),
            ),
            (
                json!({"op": "add", "path": "emails", "value": {"value": "c", "primary": true}}),
                "emails",
                json!([{"value": "a", "type": "work", "primary": false}, {"value": "b"},
                    {"value": "c", "primary": true}]),
            ),
            (
                json!({"op": "replace", "path": "emails", "value": [{"value": "c"}]}),
                "emails",
                json!([{"value": "c"}]),
            ),
            (
                json!({"op": "replace", "path": "emails[type eq \"work\"].value", "value": "c"}),
                "emails",
                json!([{"value": "c", "type": "work", "primary": true}, {"value": "b"}]),
            ),
            (
                json!({"op": "replace", "path": "emails[value eq \"a\"]", "value": {"value": "c"}}),
                "emails",
                json!([{"value": "c"}, {"value": "b"}]),
            ),
            (
                json!({"op": "add", "path": "emails[value eq \"a\"]", "value": {"value": "c"}}),
                "emails",
                json!([{"value": "c", "type": "work", "primary": true}, {"value": "b"}]),
            ),
            (
                json!({"op": "add", "path": "emails[type eq \"home\"].value", "value": "c"}),
                "emails",
                json!([{"value": "a", "type": "work", "primary": true}, {"value": "b"},
                    {"value": "c", "type": "home"}]),
            ),
            (
                json!({"op": "remove", "path": "emails[value eq \"a\"]", "value": 5}),
                "emails",
                json!([{"value": "b"}]),
            ),
            (
                json!({"op": "remove", "path": "emails", "value": [{"value": "b"}]}),
                "emails",
                json!([{"value": "a", "type": "work", "primary": true}]),
            ),
            (
                json!({"op": "remove", "path": "emails.value", "value": "b"}),
                "emails",
                json!([{"value": "a", "type": "work", "primary": true}]),
            ),
            (
                json!({"op": "remove", "path": "emails.type"}),
                "emails",
                json!([{"value": "a", "primary": true}, {"value": "b"}]),
            ),
            (
                json!({"op": "remove", "path": "emails", "value": [{"unknown": "b"}]}),
                "emails",
                eva()["emails"].clone(),
            ),
            (
                json!({"op": "remove", "path": "emails", "value": []}),
                "emails",
                eva()["emails"].clone(),
            ),
            (json!({"op": "replace", "path": "emails", "value": []}), "emails", json!(null)),
            (json!({"op": "remove", "path": "emails", "value": null}), "emails", json!(null)),
            (json!({"op": "remove", "path": "emails"}), "emails", json!(null)),
            (json!({"op": "remove", "path": "title"}), "title", json!(null)),
        ] {
            let after = patch(json!([operation])).unwrap_or_else(|e| panic!("{operation}: {e:?}"));
            assert_eq!(after[name], expected, "{operation}");
        }
    }

    /// To replace what is not there is to add it.
    #[test]
    fn the_first_value_of_a_list() {
        let user = json!({"userName": "eva"}).as_object().unwrap().clone();
        let change = json!({"op": "replace", "path": "emails.value", "value": "a"});
        let after = apply(&USER, &user, &json!({ "Operations": [change] })).unwrap();
        assert_eq!(after.document["emails"], json!([{"value": "a"}]));
    }

    /// As Entra ID and Okta send them.
    #[test]
    fn members_of_a_group() {
        let group = json!({"displayName": "Staff"}).as_object().unwrap().clone();
        let patch = |operations: Value| {
            apply(&GROUP, &group, &json!({ "Operations": operations })).map(|patched| {
                assert!(!patched.document.contains_key("members"));
                let Members { replace, add, remove } = patched.apart;
                (replace, Vec::from_iter(add).concat(), Vec::from_iter(remove).concat())
            })
        };
        let some = |ids: &str| -> Value {
            ids.chars().map(|id| json!({"value": id.to_string(), "display": "x"})).collect()
        };
        let (add, remove) = (
            |ids| json!({"op": "Add", "path": "members", "value": some(ids)}),
            |ids| json!({"op": "Remove", "path": "members", "value": some(ids)}),
        );
        for (operations, expected) in [
            (json!([add("ab"), add("c")]), (false, "abc", "")),
            (json!([add("ab"), remove("b")]), (false, "a", "b")),
            (json!([remove("ab"), add("b")]), (false, "b", "a")),
            (json!([remove("")]), (false, "", "")),
            (json!([add("")]), (false, "", "")),
            (json!([{"op": "remove", "path": "members"}, add("c")]), (true, "c", "")),
            (json!([{"op": "remove", "path": "members", "value": null}]), (true, "", "")),
            (json!([{"op": "remove", "path": "members[value eq \"a\"]"}]), (false, "", "a")),
            (
                json!([{"op": "remove", "path": "members[value eq \"a\" or value eq \"b\"]"}]),
                (false, "", "ab"),
            ),
            (json!([{"op": "remove", "path": "members.value", "value": "a"}]), (false, "", "a")),
            (json!([{"op": "add", "path": "members.value", "value": "a"}]), (false, "a", "")),
            (json!([{"op": "add", "path": "members", "value": some("a")[0]}]), (false, "a", "")),
            (
                json!([add("a"), {"op": "replace", "path": "members", "value": some("b")}]),
                (true, "b", ""),
            ),
            (
                json!([{"op": "replace", "value": {"members": some("b"), "displayName": "S"}}]),
                (true, "b", ""),
            ),
            (json!([{"op": "replace", "value": {"displayName": "S"}}]), (false, "", "")),
            (json!([{"op": "replace", "path": "members", "value": []}]), (true, "", "")),
            (
                json!([{"op": "replace", "value": {"members.type": "User", "members.display": null}}]),
                (false, "", ""),
            ),
        ] {
            let (replace, add, remove) = expected;
            let expected = (replace, add.to_owned(), remove.to_owned());
            assert_eq!(patch(operations.clone()), Ok(expected), "{operations}");
        }
        for (operation, kind) in [
            (json!({"op": "remove", "path": "members[value ne \"a\"]"}), Kind::InvalidPath),
            (json!({"op": "remove", "path": "members[display eq \"a\"]"}), Kind::InvalidPath),
            (
                json!({"op": "replace", "path": "members[value eq \"a\"]", "value": some("b")}),
                Kind::NoTarget,
            ),
            (json!({"op": "add", "path": "members", "value": "a"}), Kind::InvalidValue),
            (json!({"op": "add", "path": "members", "value": [{"$ref": "a"}]}), Kind::InvalidValue),
            (json!({"op": "replace", "path": "members", "value": [{}]}), Kind::InvalidValue),
            (json!({"op": "remove", "path": "members", "value": 5}), Kind::InvalidValue),
            (json!({"op": "add", "path": "members"}), Kind::InvalidValue),
            (json!({"op": "remove", "path": "displayName"}), Kind::Mutability),
        ] {
            let result = patch(json!([operation]));
            assert_eq!(result.unwrap_err().kind, kind, "{operation}");
        }
        // The last operation counts, however the id is written.
        let id = "a1b2c3d4-0000-4000-8000-00000000000a";
        let one = |op, id: String| json!({"op": op, "path": "members", "value": [{"value": id}]});
        let twice = json!([one("remove", id.to_uppercase()), one("add", id.into())]);
        assert_eq!(patch(twice), Ok((false, id.into(), String::new())));
        let whole = |group| members(&GROUP, &group).map(|ids| ids.map(|ids| ids.len()));
        assert_eq!(whole(json!({"displayName": "x"})), Ok(None));
        assert_eq!(whole(json!({"members": null})), Ok(None));
        assert_eq!(whole(json!({"Members": []})), Ok(Some(0)));
        assert_eq!(whole(json!({"members": some("ab")})), Ok(Some(2)));
        assert!(whole(json!({"members": [{"$ref": "x"}]})).is_err());
    }

    #[test]
    fn large_requests_are_refused() {
        let emails = |range: std::ops::Range<usize>| -> Value {
            range.map(|n| json!({"value": n.to_string()})).collect()
        };
        let add = |values| json!({"op": "add", "path": "emails", "value": values});
        for (operations, expected) in [
            (json!([add(emails(0..998))]), None),
            (json!([add(emails(0..999))]), Some(Kind::InvalidValue)),
            (json!([add(emails(0..1001))]), Some(Kind::InvalidValue)),
            (vec![add(emails(0..1)); 1000].into(), None),
            (vec![add(emails(0..1)); 1001].into(), Some(Kind::InvalidValue)),
        ] {
            assert_eq!(patch(operations).err().map(|problem| problem.kind), expected);
        }
    }

    #[test]
    fn a_change_that_is_refused() {
        for (operation, expected) in [
            (json!({"op": "move", "path": "active"}), Kind::InvalidSyntax),
            (json!({"path": "active"}), Kind::InvalidSyntax),
            (json!("add"), Kind::InvalidSyntax),
            (json!({"op": "remove"}), Kind::NoTarget),
            (json!({"op": "add", "value": "x"}), Kind::InvalidValue),
            (json!({"op": "add", "path": "active"}), Kind::InvalidValue),
            (json!({"op": "add", "path": "active", "value": 1}), Kind::InvalidValue),
            (json!({"op": "add", "path": "activ", "value": true}), Kind::InvalidPath),
            (json!({"op": "add", "path": 1, "value": true}), Kind::InvalidPath),
            (json!({"op": "replace", "path": "id", "value": "x"}), Kind::Mutability),
            (json!({"op": "remove", "path": "userName"}), Kind::Mutability),
            (json!({"op": "replace", "path": "userName", "value": " "}), Kind::InvalidValue),
            (
                json!({"op": "replace", "path": "emails[type eq \"home\"].value", "value": "c"}),
                Kind::NoTarget,
            ),
            (
                json!({"op": "add", "path": "emails[type ne \"work\" and type pr]", "value": {"value": "c"}}),
                Kind::NoTarget,
            ),
        ] {
            let result = patch(json!([{"op": "replace", "path": "active", "value": false},
                operation]));
            assert_eq!(result.map_err(|e| e.kind), Err(expected), "{operation}");
        }
        for message in [
            json!([]),
            json!({}),
            json!({"Operations": []}),
            json!({"schemas": [USER.id], "Operations": [{"op": "remove", "path": "name"}]}),
        ] {
            let problem = apply(&USER, &eva(), &message).unwrap_err();
            assert_eq!(problem.kind, Kind::InvalidSyntax, "{message}");
        }
    }
}
