//! MAG types as artifacts carry them: canonical JSON, so two types are the same
//! exactly when their JSON is.

use std::sync::{Arc, OnceLock};

use mag::schema::TypeSchema;
use mag::types::ConcreteType;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{json, Value};

/// A type and what the compiler knows about it, worked out when first asked for:
/// an artifact repeats its types in every port, and a run asks about few of them.
#[derive(Debug, Clone)]
pub(crate) struct Type(Arc<TypeFacts>);

#[derive(Debug)]
struct TypeFacts {
    json: Value,
    id: OnceLock<String>,
    parsed: OnceLock<Result<Parsed, String>>,
}

#[derive(Debug)]
struct Parsed {
    id: String,
    schema: TypeSchema,
    constructors: Vec<Constructor>,
}

/// One alternative of an ADT, with the id a value built by it carries.
#[derive(Debug, Clone)]
pub(crate) struct Constructor {
    pub(crate) name: String,
    pub(crate) id: String,
    pub(crate) payload: Type,
}

impl Type {
    pub(crate) fn from_json(json: Value) -> Self {
        Self(Arc::new(TypeFacts {
            json,
            id: OnceLock::new(),
            parsed: OnceLock::new(),
        }))
    }

    /// A type whose id the compiler wrote beside it.
    pub(crate) fn with_id(json: Value, id: String) -> Self {
        Self(Arc::new(TypeFacts {
            json,
            id: OnceLock::from(id),
            parsed: OnceLock::new(),
        }))
    }

    pub(crate) fn primitive(name: &str) -> Self {
        Self::from_json(json!({"kind": "primitive", "name": name}))
    }

    pub(crate) fn list_of(item: &Type) -> Self {
        Self::from_json(json!({"kind": "list", "item": item}))
    }

    pub(crate) fn json(&self) -> &Value {
        &self.0.json
    }

    /// The id written beside the type or, without one, the one it has. A type
    /// the compiler cannot read has none.
    pub(crate) fn id(&self) -> &str {
        self.0
            .id
            .get_or_init(|| self.true_id().unwrap_or_default().to_owned())
    }

    pub(crate) fn true_id(&self) -> Result<&str, &str> {
        self.parsed().map(|parsed| parsed.id.as_str())
    }

    pub(crate) fn is_product(&self) -> bool {
        self.json()["kind"] == "product"
    }

    pub(crate) fn is_adt(&self) -> bool {
        self.json()["kind"] == "adt"
    }

    pub(crate) fn is_named(&self, name: &str) -> bool {
        self.json()["kind"] == "named" && self.json()["name"] == name
    }

    pub(crate) fn has_constructor(&self, name: &str) -> bool {
        let constructors = self.json()["constructors"].as_array();
        constructors.is_some_and(|all| all.iter().any(|constructor| constructor["name"] == name))
    }

    pub(crate) fn constructor(&self, name: &str) -> Option<&Constructor> {
        let constructors = &self.parsed().ok()?.constructors;
        constructors
            .iter()
            .find(|constructor| constructor.name == name)
    }

    /// Why `value` is not of this type.
    pub(crate) fn violation(&self, value: &Value) -> Option<String> {
        let schema = match self.parsed() {
            Ok(parsed) => &parsed.schema,
            Err(error) => return Some(format!("semantic validation failed: {error}")),
        };
        let report = schema.validate_value(value.clone());
        if report.ok {
            return None;
        }
        let violation = report.violations.first();
        Some(match (violation, report.error) {
            (Some(violation), _) => format!("{}: {}", violation.path, violation.message),
            (None, Some(error)) => error.message,
            (None, None) => "semantic value does not conform".to_owned(),
        })
    }

    fn parsed(&self) -> Result<&Parsed, &str> {
        self.0
            .parsed
            .get_or_init(|| parse(&self.0.json).map_err(|error| error.to_string()))
            .as_ref()
            .map_err(String::as_str)
    }
}

fn parse(json: &Value) -> Result<Parsed, mag::error::MagError> {
    let concrete = mag::json::concrete_type_from_json(json)?;
    let constructors = match &concrete {
        ConcreteType::Adt { constructors, .. } => constructors
            .iter()
            .map(|constructor| {
                Ok(Constructor {
                    name: constructor.name.clone(),
                    id: concrete
                        .constructor_id(&constructor.name)?
                        .as_str()
                        .to_owned(),
                    payload: Type::from_json(mag::json::concrete_type_to_json(
                        &constructor.payload,
                    )?),
                })
            })
            .collect::<Result<_, mag::error::MagError>>()?,
        _ => Vec::new(),
    };
    Ok(Parsed {
        id: concrete.stable_id().to_string(),
        schema: TypeSchema::from_concrete(&concrete)?,
        constructors,
    })
}

impl PartialEq for Type {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0.json == other.0.json
    }
}

impl Serialize for Type {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.json.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Type {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Value::deserialize(deserializer).map(Self::from_json)
    }
}
