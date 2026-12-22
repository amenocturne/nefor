//! Tool catalog assembled from normalized `tool.register` events.

use std::collections::HashMap;

use serde_json::Value;
use tokio::sync::Mutex;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolExecution {
    Routed,
    ProviderNative { provider: String },
}

impl ToolExecution {
    fn parse(value: Option<&Value>) -> Option<Self> {
        let Some(value) = value else {
            return Some(Self::Routed);
        };
        let object = value.as_object()?;
        if !object
            .keys()
            .all(|key| matches!(key.as_str(), "kind" | "provider"))
        {
            return None;
        }
        match object.get("kind").and_then(Value::as_str) {
            Some("routed") if !object.contains_key("provider") => Some(Self::Routed),
            Some("provider_native") => object
                .get("provider")
                .and_then(Value::as_str)
                .filter(|provider| !provider.trim().is_empty())
                .map(|provider| Self::ProviderNative {
                    provider: provider.to_owned(),
                }),
            _ => None,
        }
    }

    pub fn is_routed(&self) -> bool {
        matches!(self, Self::Routed)
    }

    pub fn native_provider(&self) -> Option<&str> {
        match self {
            Self::Routed => None,
            Self::ProviderNative { provider } => Some(provider),
        }
    }
}

pub type Registrations<T> = Mutex<HashMap<String, Vec<T>>>;

pub async fn register_from<T>(
    inner: &Registrations<T>,
    from: &str,
    mut tools: Vec<T>,
    owner_of: impl Fn(&mut T) -> &mut String,
) {
    for tool in &mut tools {
        let owner = owner_of(tool);
        if owner.is_empty() {
            *owner = from.to_owned();
        }
    }
    let mut catalog = inner.lock().await;
    if tools.is_empty() {
        catalog.remove(from);
    } else {
        catalog.insert(from.to_owned(), tools);
    }
}

pub async fn project_names<T: Clone>(
    inner: &Registrations<T>,
    names: &[String],
    name_of: impl Fn(&T) -> &str,
) -> Vec<T> {
    let catalog = inner.lock().await;
    names
        .iter()
        .filter_map(|name| {
            catalog
                .values()
                .flat_map(|tools| tools.iter())
                .find(|tool| name_of(tool) == name.as_str())
                .cloned()
        })
        .collect()
}

pub fn parse_tools<T>(
    value: &Value,
    build: impl Fn(&Value, String, String, String, ToolExecution) -> T,
) -> Vec<T> {
    let Some(tools) = value.as_array() else {
        return Vec::new();
    };
    tools
        .iter()
        .filter_map(|tool| {
            let name = tool.get("name").and_then(Value::as_str)?.to_owned();
            let owner = tool
                .get("owner")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let description = tool
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let execution = ToolExecution::parse(tool.get("execution"))?;
            Some(build(tool, name, owner, description, execution))
        })
        .collect()
}
