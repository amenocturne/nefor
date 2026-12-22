//! Tool catalog assembled from normalized `tool.register` events.

pub use nefor_provider_toolkit::catalog::ToolExecution;
use nefor_provider_toolkit::catalog::{self, Registrations};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolSpec {
    pub name: String,
    pub owner: String,
    pub description: String,
    pub parameters: Value,
    pub execution: ToolExecution,
}

#[derive(Debug, Default)]
pub struct ToolCatalog {
    inner: Registrations<ToolSpec>,
}

impl ToolCatalog {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn register_from(&self, from: &str, tools: Vec<ToolSpec>) {
        catalog::register_from(&self.inner, from, tools, |tool| &mut tool.owner).await;
    }

    pub async fn to_openai_tools(&self) -> Vec<Value> {
        let catalog = self.inner.lock().await;
        Self::format_openai_tools(catalog.values().flatten())
    }

    pub async fn project_names(&self, names: &[String]) -> Vec<ToolSpec> {
        catalog::project_names(&self.inner, names, |tool| &tool.name).await
    }

    pub fn format_openai_tools<'a>(tools: impl IntoIterator<Item = &'a ToolSpec>) -> Vec<Value> {
        tools
            .into_iter()
            .filter(|tool| tool.execution.is_routed())
            .map(|tool| {
                serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.parameters,
                    }
                })
            })
            .collect()
    }

    pub fn parse_tools(value: &Value) -> Vec<ToolSpec> {
        catalog::parse_tools(value, |tool, name, owner, description, execution| {
            let parameters = tool
                .get("parameters")
                .cloned()
                .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
            ToolSpec {
                name,
                owner,
                description,
                execution,
                parameters,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn routed(name: &str) -> ToolSpec {
        ToolSpec {
            name: name.into(),
            owner: "basic-tools".into(),
            description: "tool".into(),
            parameters: json!({"type":"object"}),
            execution: ToolExecution::Routed,
        }
    }

    #[tokio::test]
    async fn generic_openai_excludes_provider_native_from_schema_and_routing() {
        let catalog = ToolCatalog::new();
        catalog
            .register_from(
                "tool-gate",
                vec![
                    routed("read_file"),
                    ToolSpec {
                        name: "web_search".into(),
                        owner: "chatgpt".into(),
                        description: "search".into(),
                        parameters: json!({}),
                        execution: ToolExecution::ProviderNative {
                            provider: "chatgpt".into(),
                        },
                    },
                ],
            )
            .await;
        let tools = catalog.to_openai_tools().await;
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["function"]["name"], "read_file");
    }

    #[test]
    fn parses_closed_execution_and_defaults_omission_to_routed() {
        let parsed = ToolCatalog::parse_tools(&json!([
            {"name":"legacy","parameters":{}},
            {"name":"web_search","owner":"chatgpt","parameters":{},"execution":{"kind":"provider_native","provider":"chatgpt"}},
            {"name":"bad","execution":{"kind":"future"}}
        ]));
        assert_eq!(parsed.len(), 2);
        assert!(parsed[0].execution.is_routed());
        assert!(!parsed[1].execution.is_routed());
    }
}
