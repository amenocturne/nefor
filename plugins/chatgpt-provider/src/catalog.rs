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
    use serde_json::json;

    use super::*;

    #[tokio::test]
    async fn a_registered_tool_says_who_owns_and_who_runs_it() {
        let native = json!({ "kind": "provider_native", "provider": "chatgpt" });
        let tools = json!([
            { "name": "read_file", "owner": "basic-tools", "parameters": { "type": "object" } },
            { "name": "unowned", "execution": { "kind": "routed" } },
            { "name": "web_search", "owner": "chatgpt", "execution": native },
            { "name": "unclear", "execution": { "kind": "future" } },
        ]);
        let catalog = ToolCatalog::new();
        let parsed = ToolCatalog::parse_tools(&tools);
        catalog.register_from("tool-gate", parsed).await;
        let names = ["web_search", "unowned", "read_file", "unclear"].map(str::to_owned);
        let found = catalog.project_names(&names).await;
        let found: Vec<_> = found
            .iter()
            .map(|tool| {
                (
                    tool.name.as_str(),
                    tool.owner.as_str(),
                    tool.execution.is_routed(),
                )
            })
            .collect();
        assert_eq!(
            found,
            [
                ("web_search", "chatgpt", false),
                ("unowned", "tool-gate", true),
                ("read_file", "basic-tools", true),
            ]
        );
    }
}
