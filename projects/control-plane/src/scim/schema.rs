//! The attributes that this product keeps, and how their values are read.

use std::collections::HashSet;

use serde_json::{Map, Value, json};

use super::{Kind, Problem, Result};

pub type Document = Map<String, Value>;

/// In one attribute. The changes of a list are compared while others wait.
const MOST_VALUES: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Type {
    Text,
    Boolean,
    Time,
    /// The address of a resource with this name.
    Reference(&'static str),
    Complex(&'static [Attribute]),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Attribute {
    pub name: &'static str,
    pub kind: Type,
    pub description: &'static str,
    /// A list of values.
    pub many: bool,
    pub required: bool,
    /// Upper and lower case are different.
    pub exact: bool,
    pub read_only: bool,
    pub unique: bool,
    /// Also when the caller did not ask for it.
    pub always: bool,
    /// So many values that they are stored on their own, and changed without reading them all.
    /// Each has a `value` that identifies it.
    pub apart: bool,
}

const fn attribute(name: &'static str, kind: Type, description: &'static str) -> Attribute {
    Attribute {
        name,
        kind,
        description,
        many: false,
        required: false,
        exact: false,
        read_only: false,
        unique: false,
        always: false,
        apart: false,
    }
}

/// Every resource has these, and no schema lists them.
const COMMON: &[Attribute] = &[
    Attribute {
        exact: true,
        read_only: true,
        many: true,
        always: true,
        ..attribute("schemas", Type::Text, "")
    },
    Attribute { exact: true, read_only: true, always: true, ..attribute("id", Type::Text, "") },
    Attribute { exact: true, ..attribute("externalId", Type::Text, "") },
    Attribute {
        read_only: true,
        ..attribute(
            "meta",
            Type::Complex(&[
                Attribute { exact: true, ..attribute("resourceType", Type::Text, "") },
                attribute("created", Type::Time, ""),
                attribute("lastModified", Type::Time, ""),
                Attribute { exact: true, ..attribute("location", Type::Text, "") },
            ]),
            "",
        )
    },
];

pub struct Schema {
    pub id: &'static str,
    pub name: &'static str,
    pub endpoint: &'static str,
    pub description: &'static str,
    pub attributes: &'static [Attribute],
    /// What the standard has besides, and this product does not keep.
    foreign: &'static [&'static str],
}

pub static USER: Schema = Schema {
    id: "urn:ietf:params:scim:schemas:core:2.0:User",
    name: "User",
    endpoint: "/Users",
    description: "Somebody who signs in with OpenID Connect",
    attributes: &[
        Attribute {
            required: true,
            unique: true,
            ..attribute("userName", Type::Text, "Name in the list of users and in the audit log")
        },
        attribute(
            "name",
            Type::Complex(&[
                attribute("formatted", Type::Text, "The whole name"),
                attribute("familyName", Type::Text, "Family name"),
                attribute("givenName", Type::Text, "Given name"),
            ]),
            "Name of the person",
        ),
        attribute("displayName", Type::Text, "Name that is shown to others"),
        Attribute {
            many: true,
            ..attribute(
                "emails",
                Type::Complex(&[
                    attribute("value", Type::Text, "The address"),
                    attribute("type", Type::Text, "For example 'work'"),
                    attribute("primary", Type::Boolean, "Only one address is the primary one"),
                ]),
                "Email addresses. Nothing is sent to them",
            )
        },
        attribute("active", Type::Boolean, "Whether the person may sign in"),
    ],
    foreign: &[
        "nickName",
        "profileUrl",
        "title",
        "userType",
        "preferredLanguage",
        "locale",
        "timezone",
        "password",
        "phoneNumbers",
        "ims",
        "photos",
        "addresses",
        "groups",
        "entitlements",
        "roles",
        "x509Certificates",
    ],
};

pub static GROUP: Schema = Schema {
    id: "urn:ietf:params:scim:schemas:core:2.0:Group",
    name: "Group",
    endpoint: "/Groups",
    description: "People who get roles together",
    attributes: &[
        Attribute {
            required: true,
            unique: true,
            ..attribute("displayName", Type::Text, "Name that roles are given to")
        },
        Attribute {
            many: true,
            apart: true,
            ..attribute(
                "members",
                Type::Complex(&[
                    Attribute {
                        exact: true,
                        ..attribute("value", Type::Text, "The id of a user. Groups have no groups")
                    },
                    Attribute {
                        exact: true,
                        read_only: true,
                        ..attribute("$ref", Type::Reference("User"), "The address of the user")
                    },
                    Attribute {
                        read_only: true,
                        ..attribute("display", Type::Text, "The name of the user")
                    },
                    Attribute {
                        exact: true,
                        read_only: true,
                        ..attribute("type", Type::Text, "Always 'User'")
                    },
                ]),
                "Users in the group",
            )
        },
    ],
    foreign: &[],
};

/// The attribute that a name stands for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Place {
    Known {
        attribute: &'static Attribute,
        sub: Option<&'static Attribute>,
    },
    /// Of the standard or an extension, and not kept here.
    Foreign,
    Unknown,
}

fn find(attributes: &'static [Attribute], name: &str) -> Option<&'static Attribute> {
    attributes.iter().find(|attribute| attribute.name.eq_ignore_ascii_case(name))
}

impl Attribute {
    /// Nothing for one without parts.
    pub fn parts(&self) -> &'static [Attribute] {
        match self.kind {
            Type::Complex(parts) => parts,
            _ => &[],
        }
    }

    pub fn part(&self, name: &str) -> Option<&'static Attribute> {
        find(self.parts(), name)
    }

    fn wrong(&self, expected: &str) -> Problem {
        Problem::new(Kind::InvalidValue, format!("'{}' has to be {expected}", self.name))
    }

    /// One value of this attribute. `None` when there is nothing in it.
    pub fn read_one(&self, value: &Value) -> Result<Option<Value>> {
        Ok(match (self.kind, value) {
            (_, Value::Null) => None,
            // PostgreSQL and SQL Server cannot store it.
            (Type::Text, Value::String(text)) if text.contains('\0') => {
                return Err(self.wrong("a text without NUL characters"));
            }
            (Type::Text | Type::Reference(_), Value::String(_))
            | (Type::Boolean, Value::Bool(_)) => Some(value.clone()),
            // Entra ID sends "False".
            (Type::Boolean, Value::String(text)) if text.eq_ignore_ascii_case("true") => {
                Some(true.into())
            }
            (Type::Boolean, Value::String(text)) if text.eq_ignore_ascii_case("false") => {
                Some(false.into())
            }
            (Type::Complex(parts), Value::Object(fields)) => {
                let read = read_fields(parts, fields)?;
                (!read.is_empty()).then(|| read.into())
            }
            (Type::Text | Type::Reference(_), _) => return Err(self.wrong("a text")),
            (Type::Boolean, _) => return Err(self.wrong("true or false")),
            (Type::Time, _) => return Err(self.wrong("a time")),
            (Type::Complex(_), _) => return Err(self.wrong("an object")),
        })
    }

    /// All values of this attribute. A list with one value may come without its brackets.
    pub fn read(&self, value: &Value) -> Result<Option<Value>> {
        if !self.many {
            return self.read_one(value);
        }
        let given = match value {
            Value::Array(values) => values.as_slice(),
            one => std::slice::from_ref(one),
        };
        self.limit(given)?;
        let (mut read, mut known) = (vec![], HashSet::new());
        for value in given {
            read.extend(self.read_one(value)?.filter(|value| known.insert(value.clone())));
        }
        Ok((!read.is_empty()).then(|| read.into()))
    }

    pub fn limit(&self, values: &[Value]) -> Result<()> {
        match values.len() > MOST_VALUES && !self.apart {
            true => Err(self.wrong(&format!("at most {MOST_VALUES} values"))),
            false => Ok(()),
        }
    }

    fn describe(&self) -> Value {
        let mut description = json!({
            "name": self.name,
            "type": match self.kind {
                Type::Text => "string",
                Type::Boolean => "boolean",
                Type::Time => "dateTime",
                Type::Reference(_) => "reference",
                Type::Complex(_) => "complex",
            },
            "multiValued": self.many,
            "description": self.description,
            "required": self.required,
            "mutability": if self.read_only { "readOnly" } else { "readWrite" },
            "returned": if self.always { "always" } else { "default" },
        });
        match self.kind {
            Type::Text => {
                description["caseExact"] = self.exact.into();
                description["uniqueness"] = if self.unique { "server" } else { "none" }.into();
            }
            Type::Reference(name) => {
                description["referenceTypes"] = json!([name]);
                description["caseExact"] = true.into();
                description["uniqueness"] = "none".into();
            }
            Type::Complex(parts) => {
                description["subAttributes"] = parts.iter().map(Self::describe).collect();
            }
            _ => {}
        }
        description
    }
}

fn read_fields(attributes: &'static [Attribute], given: &Document) -> Result<Document> {
    let mut read = Document::new();
    for (name, value) in given {
        let Some(attribute) = find(attributes, name).filter(|a| !a.read_only) else { continue };
        let Some(value) = attribute.read(value)? else { continue };
        if read.insert(attribute.name.into(), value).is_some() {
            return Err(Problem::new(Kind::InvalidSyntax, format!("'{name}' is there twice")));
        }
    }
    Ok(read)
}

impl Schema {
    fn attributes(&self) -> impl Iterator<Item = &'static Attribute> {
        COMMON.iter().chain(self.attributes)
    }

    /// `name`, `name.familyName`, or the same with the schema in front of it.
    pub fn place(&self, name: &str) -> Place {
        let own = name
            .get(..self.id.len())
            .filter(|start| start.eq_ignore_ascii_case(self.id))
            .and_then(|_| name[self.id.len()..].strip_prefix(':'));
        let name = match own {
            Some(name) => name,
            None if name.get(..4).is_some_and(|start| start.eq_ignore_ascii_case("urn:")) => {
                return Place::Foreign;
            }
            None => name,
        };
        let (name, part) = match name.split_once('.') {
            Some((name, part)) => (name, Some(part)),
            None => (name, None),
        };
        let Some(attribute) = self.attributes().find(|a| a.name.eq_ignore_ascii_case(name)) else {
            let foreign = self.foreign.iter().any(|known| known.eq_ignore_ascii_case(name));
            return if foreign { Place::Foreign } else { Place::Unknown };
        };
        match part.map(|part| attribute.part(part)) {
            None => Place::Known { attribute, sub: None },
            Some(Some(sub)) => Place::Known { attribute, sub: Some(sub) },
            // Such as `name.middleName`.
            Some(None) if attribute.parts().is_empty() => Place::Unknown,
            Some(None) => Place::Foreign,
        }
    }

    /// What the caller may set in a whole resource.
    pub fn read(&self, given: &Value) -> Result<Document> {
        let Value::Object(given) = given else {
            return Err(Problem::new(Kind::InvalidSyntax, "the body has to be an object"));
        };
        let mut read = read_fields(self.attributes, given)?;
        read.extend(read_fields(COMMON, given)?);
        self.check(&read)?;
        Ok(read)
    }

    /// The rules for a resource as a whole.
    pub fn check(&self, document: &Document) -> Result<()> {
        for attribute in self.attributes() {
            let value = document.get(attribute.name);
            let empty = value.is_none_or(|v| v.as_str().is_some_and(|text| text.trim().is_empty()));
            if attribute.required && empty {
                let detail = format!("'{}' is required", attribute.name);
                return Err(Problem::new(Kind::InvalidValue, detail));
            }
            let primary = |value: &&Value| value["primary"] == true;
            let values = value.and_then(Value::as_array).into_iter().flatten();
            if values.filter(primary).count() > 1 {
                let detail = format!("'{}' can have only one primary value", attribute.name);
                return Err(Problem::new(Kind::InvalidValue, detail));
            }
        }
        Ok(())
    }

    pub fn describe(&self, base: &str) -> Value {
        json!({
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:Schema"],
            "id": self.id,
            "name": self.name,
            "description": self.description,
            "attributes": self.attributes.iter().map(Attribute::describe).collect::<Vec<_>>(),
            "meta": { "resourceType": "Schema", "location": format!("{base}/Schemas/{}", self.id) },
        })
    }

    pub fn resource_type(&self, base: &str) -> Value {
        json!({
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:ResourceType"],
            "id": self.name,
            "name": self.name,
            "description": self.description,
            "endpoint": self.endpoint,
            "schema": self.id,
            "meta": {
                "resourceType": "ResourceType",
                "location": format!("{base}/ResourceTypes/{}", self.name),
            },
        })
    }
}

/// Which attributes the caller wants to see, from the parameters of the request.
#[derive(Debug, Default)]
pub struct Selection {
    only: Option<Vec<Place>>,
    without: Vec<Place>,
}

impl Selection {
    pub fn new(schema: &Schema, attributes: Option<&str>, excluded: Option<&str>) -> Self {
        let places = |names: &str| -> Vec<Place> {
            let names = names.split(',').map(str::trim).filter(|name| !name.is_empty());
            names.map(|name| schema.place(name)).collect()
        };
        let only = attributes.map(places).filter(|places| !places.is_empty());
        Self { only, without: excluded.map(places).unwrap_or_default() }
    }

    pub fn apply(&self, schema: &Schema, mut resource: Document) -> Document {
        resource.retain(|name, value| {
            let Some(attribute) = schema.attributes().find(|a| a.name == name) else { return true };
            if attribute.always {
                return true;
            }
            // Its parts that are named, or `None` when the whole attribute is.
            let named = |places: &[Place]| -> Option<Vec<&'static str>> {
                let mut parts = vec![];
                for place in places {
                    match place {
                        Place::Known { attribute: a, sub } if a.name == name => match sub {
                            Some(sub) => parts.push(sub.name),
                            None => return None,
                        },
                        _ => {}
                    }
                }
                Some(parts)
            };
            if let Some(only) = &self.only
                && let Some(parts) = named(only)
            {
                keep(value, |part| parts.contains(&part));
            }
            match named(&self.without) {
                None => return false,
                Some(parts) if !parts.is_empty() => keep(value, |part| !parts.contains(&part)),
                Some(_) => {}
            }
            !is_empty(value)
        });
        resource
    }
}

/// Removes other parts of a value, or of all values of a list.
fn keep(value: &mut Value, wanted: impl Fn(&str) -> bool + Copy) {
    match value {
        Value::Array(values) => {
            values.iter_mut().for_each(|value| keep(value, wanted));
            values.retain(|value| !is_empty(value));
        }
        Value::Object(fields) => fields.retain(|name, _| wanted(name)),
        simple => *simple = Value::Null,
    }
}

pub fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(values) => values.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(given: Value) -> Kind {
        USER.read(&given).unwrap_err().kind
    }

    #[test]
    fn a_user_as_providers_send_it() {
        let read = USER
            .read(&json!({
                "schemas": [USER.id, "urn:ietf:params:scim:schemas:extension:enterprise:2.0:User"],
                "id": "chosen by the caller",
                "meta": { "resourceType": "User" },
                "USERNAME": "eva@example.com",
                "externalId": "e1",
                "active": "True",
                "name": { "givenName": "Eva", "middleName": "M", "familyName": null },
                "emails": { "value": "eva@example.com", "Primary": "true" },
                "phoneNumbers": [{ "value": "1" }],
                "displayName": null,
                "urn:ietf:params:scim:schemas:extension:enterprise:2.0:User": { "department": "x" },
            }))
            .unwrap();
        let expected = json!({
            "userName": "eva@example.com", "externalId": "e1", "active": true,
            "name": { "givenName": "Eva" },
            "emails": [{ "value": "eva@example.com", "primary": true }],
        });
        assert_eq!(Value::from(read), expected);
    }

    #[test]
    fn a_user_that_is_refused() {
        for (given, expected) in [
            (json!([]), Kind::InvalidSyntax),
            (json!({}), Kind::InvalidValue),
            (json!({ "userName": " " }), Kind::InvalidValue),
            (json!({ "userName": 1 }), Kind::InvalidValue),
            (json!({ "userName": "a\0" }), Kind::InvalidValue),
            (json!({ "userName": "a", "username": "b" }), Kind::InvalidSyntax),
            (json!({ "userName": "a", "active": "maybe" }), Kind::InvalidValue),
            (json!({ "userName": "a", "name": "Eva" }), Kind::InvalidValue),
            (json!({ "userName": "a", "emails": ["b"] }), Kind::InvalidValue),
            (
                json!({ "userName": "a", "emails": [
                    { "value": "b", "primary": true }, { "value": "c", "primary": true }] }),
                Kind::InvalidValue,
            ),
        ] {
            assert_eq!(kind(given.clone()), expected, "{given}");
        }
    }

    #[test]
    fn names_of_attributes() {
        let known = |name: &str| match USER.place(name) {
            Place::Known { attribute, sub } => (attribute.name, sub.map(|sub| sub.name)),
            other => panic!("{name}: {other:?}"),
        };
        assert_eq!(known("USERname"), ("userName", None));
        assert_eq!(known("name.familyname"), ("name", Some("familyName")));
        assert_eq!(known(&format!("{}:emails.value", USER.id)), ("emails", Some("value")));
        assert_eq!(known("meta.lastModified"), ("meta", Some("lastModified")));
        for name in ["title", "name.middleName", "urn:other:2.0:User:userName"] {
            assert_eq!(USER.place(name), Place::Foreign, "{name}");
        }
        for name in ["activ", "userName.x", "", "é"] {
            assert_eq!(USER.place(name), Place::Unknown, "{name}");
        }
    }

    #[test]
    fn only_some_attributes() {
        let user = json!({
            "schemas": [USER.id], "id": "1", "userName": "eva", "active": true,
            "name": { "givenName": "Eva", "familyName": "N" }, "emails": [{ "type": "work" }],
        });
        let select = |attributes: Option<&str>, excluded: Option<&str>| {
            let selection = Selection::new(&USER, attributes, excluded);
            let selected = selection.apply(&USER, user.as_object().unwrap().clone());
            let mut names: Vec<_> = selected.keys().cloned().collect();
            names.sort();
            (names.join(" "), selected.get("name").cloned().unwrap_or_default())
        };
        let family = json!({ "familyName": "N" });
        assert_eq!(select(Some("userName"), None).0, "id schemas userName");
        assert_eq!(select(Some("name.familyName, x"), None), ("id name schemas".into(), family));
        assert_eq!(select(Some("emails.value"), None).0, "id schemas");
        assert_eq!(select(None, Some("name,emails,id")).0, "active id schemas userName");
        let given = json!({ "givenName": "Eva" });
        assert_eq!(select(None, Some("name.familyName")).1, given);
        assert_eq!(select(Some(""), None).0, "active emails id name schemas userName");
    }
}
