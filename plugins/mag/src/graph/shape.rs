//! Algebraic input shapes of a factory contract.
//!
//! Tags are fully-qualified wire names exactly as the compiler's
//! `qualify_type` emits them (`generic-provider.ProviderOut`, `mag.Task`).
//! The shape of an input is also its firing rule:
//!
//! | shape   | written   | fires                                             |
//! |---------|-----------|---------------------------------------------------|
//! | single  | `A`       | per message: every arriving `A` activates         |
//! | union   | `(A \| B)` | on any: whichever variant arrives activates alone |
//! | product | `(A + B)` | on all: one activation per complete set           |
//!
//! The plain JSON form is a string for single, a list of tags for union and
//! `{"product": [...]}` for product.

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub(crate) struct ShapeError(&'static str);

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShapeKind {
    Single,
    Union,
    Product,
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Firing {
    /// Every arriving message is one activation.
    PerMessage,
    /// Whichever variant arrives activates alone.
    Any,
    /// Every component accumulates, then one activation.
    All,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Shape {
    Single(String),
    Union(Vec<String>),
    Product(Vec<String>),
}

impl Shape {
    #[cfg(test)]
    pub(crate) fn single(tag: impl Into<String>) -> Self {
        Self::Single(tag.into())
    }

    #[cfg(test)]
    pub(crate) fn union(tags: Vec<String>) -> Result<Self, ShapeError> {
        if tags.is_empty() {
            return Err(ShapeError("union shape needs at least one tag"));
        }
        Ok(Self::Union(tags))
    }

    #[cfg(test)]
    pub(crate) fn product(tags: Vec<String>) -> Result<Self, ShapeError> {
        if tags.is_empty() {
            return Err(ShapeError("product shape needs at least one component"));
        }
        Ok(Self::Product(tags))
    }

    /// Reads the plain JSON form: a string is single, an object with a
    /// `product` field is product, any other non-empty list is union.
    pub(crate) fn classify(value: &Value) -> Result<Self, ShapeError> {
        match value {
            Value::String(tag) => Ok(Self::Single(tag.clone())),
            Value::Object(object) if object.contains_key("product") => {
                let components = object
                    .get("product")
                    .and_then(Value::as_array)
                    .filter(|components| !components.is_empty())
                    .ok_or(ShapeError(
                        "product shape must carry a non-empty component list",
                    ))?;
                Ok(Self::Product(strings(
                    components,
                    "product component must be a string",
                )?))
            }
            Value::Array(tags) if !tags.is_empty() => {
                Ok(Self::Union(strings(tags, "union tag must be a string")?))
            }
            Value::Array(_) | Value::Object(_) => Err(ShapeError(
                "empty table is neither a union nor a product shape",
            )),
            _ => Err(ShapeError(
                "shape must be a string (single), a list (union), or { product = {...} }",
            )),
        }
    }

    #[cfg(test)]
    pub(crate) fn kind(&self) -> ShapeKind {
        match self {
            Self::Single(_) => ShapeKind::Single,
            Self::Union(_) => ShapeKind::Union,
            Self::Product(_) => ShapeKind::Product,
        }
    }

    /// The firing rule this shape carries as an input contract.
    #[cfg(test)]
    pub(crate) fn firing(&self) -> Firing {
        match self.kind() {
            ShapeKind::Single => Firing::PerMessage,
            ShapeKind::Union => Firing::Any,
            ShapeKind::Product => Firing::All,
        }
    }

    /// Every tag the shape mentions: the one single tag, a union's variants
    /// or a product's components.
    pub(crate) fn tags(&self) -> &[String] {
        match self {
            Self::Single(tag) => std::slice::from_ref(tag),
            Self::Union(tags) | Self::Product(tags) => tags,
        }
    }

    /// Whether one edge carrying `tag` is a valid input, independent of
    /// firing. A product accepts any component; which slot it fills is the
    /// firing machine's business.
    #[cfg(test)]
    pub(crate) fn accepts(&self, tag: &str) -> bool {
        self.tags().iter().any(|candidate| candidate == tag)
    }

    #[cfg(test)]
    pub(crate) fn to_json(&self) -> Value {
        match self {
            Self::Single(tag) => Value::String(tag.clone()),
            Self::Union(tags) => serde_json::json!(tags),
            Self::Product(tags) => serde_json::json!({ "product": tags }),
        }
    }
}

fn strings(values: &[Value], error: &'static str) -> Result<Vec<String>, ShapeError> {
    values
        .iter()
        .map(|value| value.as_str().map(str::to_owned).ok_or(ShapeError(error)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plain_forms_classify_and_carry_their_firing() {
        assert_eq!(
            Shape::classify(&json!("stub.In")).unwrap().kind(),
            ShapeKind::Single
        );
        assert_eq!(
            Shape::classify(&json!(["A", "B"])).unwrap().kind(),
            ShapeKind::Union
        );
        assert_eq!(
            Shape::classify(&json!({"product": ["A", "B"]}))
                .unwrap()
                .kind(),
            ShapeKind::Product
        );
        assert_eq!(
            Shape::classify(&json!("stub.In")).unwrap().firing(),
            Firing::PerMessage
        );
        assert_eq!(
            Shape::classify(&json!(["A", "B"])).unwrap().firing(),
            Firing::Any
        );
        assert_eq!(
            Shape::classify(&json!({"product": ["A", "B"]}))
                .unwrap()
                .firing(),
            Firing::All
        );
    }

    #[test]
    fn malformed_shapes_reject_with_the_kernel_messages() {
        let message = |value: Value| Shape::classify(&value).unwrap_err().to_string();
        assert_eq!(
            message(json!([])),
            "empty table is neither a union nor a product shape"
        );
        assert_eq!(
            message(json!({})),
            "empty table is neither a union nor a product shape"
        );
        assert_eq!(
            message(json!({"product": []})),
            "product shape must carry a non-empty component list"
        );
        assert_eq!(
            message(json!(3)),
            "shape must be a string (single), a list (union), or { product = {...} }"
        );
        assert_eq!(
            Shape::union(vec![]).unwrap_err().to_string(),
            "union shape needs at least one tag"
        );
        assert_eq!(
            Shape::product(vec![]).unwrap_err().to_string(),
            "product shape needs at least one component"
        );
    }

    #[test]
    fn accepts_any_mentioned_tag() {
        let product = Shape::product(vec!["A".into(), "B".into()]).unwrap();
        assert_eq!(product.tags(), ["A".to_owned(), "B".to_owned()]);
        assert!(product.accepts("B"));
        assert!(!product.accepts("C"));
        assert!(Shape::single("A").accepts("A"));
        assert_eq!(product.to_json(), json!({"product": ["A", "B"]}));
    }
}
