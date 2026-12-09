//! Semantic descriptor operations over the compiler's own types.
//!
//! Descriptors travel as JSON (`{kind, ...}`) inside artifacts and arrivals.
//! Every compatibility question is answered by `mag::types::ConcreteType`, so
//! the runtime and the compiler cannot disagree about what a type accepts.

use mag::types::ConcreteType;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub(crate) struct SemanticError(String);

fn concrete(descriptor: &Value) -> Result<ConcreteType, SemanticError> {
    mag::json::concrete_type_from_json(descriptor).map_err(|error| SemanticError(error.to_string()))
}

/// The stable identity of a descriptor (`sha256:...`).
pub(crate) fn id(descriptor: &Value) -> Result<String, SemanticError> {
    Ok(concrete(descriptor)?.stable_id().to_string())
}

/// A constructor of an ADT descriptor: its id, payload descriptor and payload id.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Constructor {
    pub(crate) id: String,
    pub(crate) payload: Value,
    pub(crate) payload_id: String,
}

pub(crate) fn constructor(descriptor: &Value, name: &str) -> Result<Constructor, SemanticError> {
    let owner = concrete(descriptor)?;
    let ConcreteType::Adt { constructors, .. } = &owner else {
        return Err(SemanticError(
            "constructor lookup requires an ADT owner".into(),
        ));
    };
    let payload = constructors
        .iter()
        .find(|candidate| candidate.name == name)
        .map(|candidate| &candidate.payload)
        .ok_or_else(|| SemanticError(format!("constructor {name:?} is not owned by this ADT")))?;
    Ok(Constructor {
        id: owner
            .constructor_id(name)
            .map_err(|error| SemanticError(error.to_string()))?
            .as_str()
            .to_owned(),
        payload: mag::json::concrete_type_to_json(payload)
            .map_err(|error| SemanticError(error.to_string()))?,
        payload_id: payload.stable_id().as_str().to_owned(),
    })
}

/// Checks that every key of a declaration map is its descriptor's identity.
pub(crate) fn validate_declarations(declarations: &Value) -> Result<(), SemanticError> {
    let declarations = declarations
        .as_object()
        .ok_or_else(|| SemanticError("semantic declarations must be an object".into()))?;
    for (key, descriptor) in declarations {
        let actual = concrete(descriptor)?.stable_id();
        if actual.as_str() != key {
            return Err(SemanticError(format!(
                "semantic declaration key {key} does not match descriptor identity {actual}"
            )));
        }
    }
    Ok(())
}

/// Whether a value of type `source` may travel an edge into `target`.
pub(crate) fn accepts(target: &Value, source: &Value) -> Result<bool, SemanticError> {
    Ok(concrete(target)?.accepts_edge_source(&concrete(source)?))
}

/// Whether the product `target` is fully covered by the given part sources.
pub(crate) fn input_covered_by(target: &Value, sources: &[Value]) -> Result<bool, SemanticError> {
    let sources = sources
        .iter()
        .map(concrete)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(concrete(target)?.input_is_covered_by(&sources))
}

/// The first schema violation of `value` against `descriptor`, as
/// `"<path>: <message>"`, or `None` when the value conforms.
pub(crate) fn violation(
    descriptor: &Value,
    value: &Value,
) -> Result<Option<String>, SemanticError> {
    let schema = mag::schema::TypeSchema::from_concrete(&concrete(descriptor)?)
        .map_err(|error| SemanticError(error.to_string()))?;
    let report = schema.validate_value(value.clone());
    if report.ok {
        return Ok(None);
    }
    let detail = match (report.violations.first(), report.error) {
        (Some(violation), _) => format!("{}: {}", violation.path, violation.message),
        (None, Some(error)) => error.message,
        (None, None) => "semantic value does not conform".to_owned(),
    };
    Ok(Some(detail))
}
