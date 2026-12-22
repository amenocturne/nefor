//! Tool catalog assembled from normalized `tool.register` events.

pub use nefor_provider_toolkit::catalog::ToolExecution;
use nefor_provider_toolkit::catalog::{self, Registrations};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolSpec {
    pub name: String,
    pub owner: String,
    pub description: String,
    pub input_schema: Value,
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

    pub async fn all(&self) -> Vec<ToolSpec> {
        self.inner
            .lock()
            .await
            .values()
            .flat_map(|tools| tools.iter().cloned())
            .collect()
    }

    pub async fn project_names(&self, names: &[String]) -> Vec<ToolSpec> {
        catalog::project_names(&self.inner, names, |tool| &tool.name).await
    }

    pub async fn owner_of(&self, name: &str) -> Option<String> {
        self.inner
            .lock()
            .await
            .values()
            .flat_map(|tools| tools.iter())
            .find(|tool| tool.name == name && tool.execution.is_routed())
            .map(|tool| tool.owner.clone())
    }

    pub fn parse_tools(value: &Value) -> Vec<ToolSpec> {
        catalog::parse_tools(value, |tool, name, owner, description, execution| {
            let input_schema = tool
                .get("input_schema")
                .or_else(|| tool.get("parameters"))
                .cloned()
                .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
            ToolSpec {
                name,
                owner,
                description,
                execution,
                input_schema,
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
            input_schema: json!({"type":"object"}),
            execution: ToolExecution::Routed,
        }
    }

    #[tokio::test]
    async fn projects_names_and_routes_only_routed_owners() {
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
                        input_schema: json!({"type":"object"}),
                        execution: ToolExecution::ProviderNative {
                            provider: "chatgpt".into(),
                        },
                    },
                ],
            )
            .await;
        assert_eq!(catalog.project_names(&["web_search".into()]).await.len(), 1);
        assert_eq!(
            catalog.owner_of("read_file").await.as_deref(),
            Some("basic-tools")
        );
        assert_eq!(catalog.owner_of("web_search").await, None);
    }

    #[test]
    fn parses_owner_and_closed_execution_with_routed_omission() {
        let parsed = ToolCatalog::parse_tools(&json!([
            {"name":"read_file","owner":"basic-tools","parameters":{},"execution":{"kind":"routed"}},
            {"name":"legacy","parameters":{}},
            {"name":"web_search","owner":"chatgpt","parameters":{},"execution":{"kind":"provider_native","provider":"chatgpt"}},
            {"name":"bad","execution":{"kind":"future"}}
        ]));
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].owner, "basic-tools");
        assert!(parsed[1].execution.is_routed());
        assert_eq!(parsed[2].execution.native_provider(), Some("chatgpt"));
    }

    #[tokio::test]
    async fn registration_supplies_legacy_owner() {
        let catalog = ToolCatalog::new();
        let mut legacy = routed("read_file");
        legacy.owner.clear();
        catalog.register_from("tool-gate", vec![legacy]).await;
        assert_eq!(
            catalog.owner_of("read_file").await.as_deref(),
            Some("tool-gate")
        );
    }
}
