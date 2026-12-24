//! Reversible tool-name projection at the ChatGPT Responses boundary.
//!
//! Nefor capability identities are provider-neutral and may contain dots or
//! Unicode. ChatGPT accepts only `[A-Za-z0-9_-]+` function names and currently
//! caps them at 64 ASCII bytes. Valid internal names are preserved. Every other
//! name becomes `__nefor_` plus the first 56 lowercase hex digits of SHA-256 of
//! its UTF-8 bytes (exactly 64 bytes). A name depends on nothing else, so a past
//! call can always be sent, also when its tool is not in this request. The map
//! back is made from the tools of each request, so
//! persisted history and routing never adopt provider aliases. Duplicate
//! internal names and the astronomically unlikely hash/provider-name collision
//! are rejected before HTTP with the colliding internal names in the diagnostic.

use std::collections::{BTreeSet, HashMap};

use serde::Deserialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::responses::request::ResponseItem;

const MAX_PROVIDER_NAME_BYTES: usize = 64;
const ENCODED_PREFIX: &str = "__nefor_";
const HASH_HEX_BYTES: usize = MAX_PROVIDER_NAME_BYTES - ENCODED_PREFIX.len();

/// A tool the model may ask for.
#[derive(Debug, Clone, Deserialize)]
pub struct Tool {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// A JSON schema.
    #[serde(default)]
    pub parameters: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderToolNameError {
    #[error("duplicate internal tool name `{name}` in ChatGPT request catalog; tool names must be unique before provider translation")]
    DuplicateInternal { name: String },
    #[error("ChatGPT provider tool-name collision on `{provider}` between internal tools `{first}` and `{second}`; rename one capability or reduce the request tool catalog")]
    Collision {
        provider: String,
        first: String,
        second: String,
    },
    #[error("ChatGPT returned unknown provider tool name `{name}`; it was not advertised in this Responses request")]
    UnknownProvider { name: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderToolNames {
    provider_to_internal: HashMap<String, String>,
}

impl ProviderToolNames {
    pub fn from_specs(specs: &[Tool]) -> Result<Self, ProviderToolNameError> {
        let mut names = BTreeSet::new();
        for spec in specs {
            if !names.insert(spec.name.clone()) {
                return Err(ProviderToolNameError::DuplicateInternal {
                    name: spec.name.clone(),
                });
            }
        }

        let mut provider_to_internal = HashMap::with_capacity(names.len());
        for internal in names {
            let provider = provider_name(&internal);
            if let Some(first) = provider_to_internal.insert(provider.clone(), internal.clone()) {
                return Err(ProviderToolNameError::Collision {
                    provider,
                    first,
                    second: internal,
                });
            }
        }
        Ok(Self {
            provider_to_internal,
        })
    }

    pub fn to_internal(&self, provider: &str) -> Result<&str, ProviderToolNameError> {
        self.provider_to_internal
            .get(provider)
            .map(String::as_str)
            .ok_or_else(|| ProviderToolNameError::UnknownProvider {
                name: provider.to_owned(),
            })
    }

    pub fn map_output_to_internal(
        &self,
        items: &mut [ResponseItem],
    ) -> Result<(), ProviderToolNameError> {
        for item in items {
            if let ResponseItem::FunctionCall { name, .. } = item {
                *name = self.to_internal(name)?.to_owned();
            }
        }
        Ok(())
    }
}

/// Gives the calls of a conversation the names ChatGPT knows them by.
pub fn map_input_to_provider(items: &mut [ResponseItem]) {
    for item in items {
        if let ResponseItem::FunctionCall { name, .. } = item {
            *name = provider_name(name);
        }
    }
}

/// The tools of `body` as the service takes them, and the names they go by
/// there. `strict` stays off: whoever runs a tool checks the arguments.
pub fn request_tools(body: &Value) -> Result<(ProviderToolNames, Vec<Value>), String> {
    let tools: Vec<Tool> = match body.get("tools") {
        None => Vec::new(),
        Some(tools) => serde_json::from_value(tools.clone())
            .map_err(|error| format!("`tools` cannot be read: {error}"))?,
    };
    let names = ProviderToolNames::from_specs(&tools).map_err(|error| error.to_string())?;
    let tools = tools.into_iter().map(|tool| {
        json!({
            "type": "function",
            "name": provider_name(&tool.name),
            "description": tool.description,
            "parameters": tool.parameters,
            "strict": false,
        })
    });
    Ok((names, tools.collect()))
}

fn provider_name(internal: &str) -> String {
    if is_valid_provider_name(internal) {
        internal.to_owned()
    } else {
        encoded_name(internal)
    }
}

pub fn is_valid_provider_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_PROVIDER_NAME_BYTES
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn encoded_name(internal: &str) -> String {
    let digest = Sha256::digest(internal.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    format!("{ENCODED_PREFIX}{}", &hex[..HASH_HEX_BYTES])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn specs(names: &[&str]) -> Vec<Tool> {
        names
            .iter()
            .map(|name| Tool {
                name: (*name).into(),
                description: String::new(),
                parameters: Map::new(),
            })
            .collect()
    }

    #[test]
    fn valid_names_are_preserved_and_invalid_names_are_stable_and_reversible() {
        let catalog = specs(&[
            "read_file",
            "git-worktree",
            "process.exec",
            "shell.script",
            "punctuation!?",
            "инструмент",
        ]);
        let first = ProviderToolNames::from_specs(&catalog).expect("mapping");
        let second = ProviderToolNames::from_specs(&catalog).expect("stable mapping");
        assert_eq!(first, second);
        assert_eq!(provider_name("read_file"), "read_file");
        assert_eq!(provider_name("git-worktree"), "git-worktree");

        for internal in [
            "process.exec",
            "shell.script",
            "punctuation!?",
            "инструмент",
        ] {
            let provider = provider_name(internal);
            assert!(is_valid_provider_name(&provider), "{provider}");
            assert_eq!(provider.len(), MAX_PROVIDER_NAME_BYTES);
            assert_eq!(first.to_internal(&provider), Ok(internal));
        }
    }

    #[test]
    fn a_request_describes_the_tools_the_model_may_ask_for() {
        let tools = json!([
            { "name": "process.exec", "description": "Runs a program",
                "parameters": { "type": "object" }, "display": {} },
            { "name": "bare" },
        ]);
        let (_, described) = request_tools(&json!({ "tools": tools })).unwrap();
        assert_eq!(
            described,
            [
                json!({ "type": "function", "name": provider_name("process.exec"),
                    "description": "Runs a program", "parameters": { "type": "object" },
                    "strict": false }),
                json!({ "type": "function", "name": "bare", "description": "",
                    "parameters": {}, "strict": false }),
            ]
        );
        assert!(request_tools(&json!({})).unwrap().1.is_empty());
        for wrong in [
            json!(true),
            json!(["read"]),
            json!([{ "name": "a" }, { "name": "a" }]),
        ] {
            assert!(
                request_tools(&json!({ "tools": wrong })).is_err(),
                "{wrong}"
            );
        }
    }

    #[test]
    fn realistic_catalog_maps_every_tool_to_a_provider_valid_name() {
        let catalog = specs(&[
            "read_file",
            "read_image",
            "write_file",
            "search_text",
            "list_dir",
            "instructions",
            "discover_instruction_files",
            "git_worktree_create",
            "process.exec",
            "shell.script",
        ]);
        let names = ProviderToolNames::from_specs(&catalog).expect("mapping");

        for tool in &catalog {
            let provider = provider_name(&tool.name);
            assert!(is_valid_provider_name(&provider), "{provider}");
            assert_eq!(names.to_internal(&provider), Ok(tool.name.as_str()));
        }
    }

    #[test]
    fn collisions_and_duplicates_fail_before_request() {
        let invalid = "process.exec";
        let alias = encoded_name(invalid);
        let collision = ProviderToolNames::from_specs(&specs(&[invalid, &alias]))
            .expect_err("valid internal alias must collide with encoded name");
        assert!(matches!(collision, ProviderToolNameError::Collision { .. }));
        assert!(collision.to_string().contains(invalid));
        assert!(collision.to_string().contains(&alias));

        assert!(matches!(
            ProviderToolNames::from_specs(&specs(&["same", "same"])),
            Err(ProviderToolNameError::DuplicateInternal { .. })
        ));
    }

    #[test]
    fn a_call_to_a_tool_the_request_does_not_have_fails_clearly() {
        let names = ProviderToolNames::from_specs(&specs(&["process.exec"])).expect("mapping");
        assert!(matches!(
            names.to_internal("made_up"),
            Err(ProviderToolNameError::UnknownProvider { .. })
        ));
    }

    #[test]
    fn response_items_round_trip_without_changing_call_correlation() {
        let names = ProviderToolNames::from_specs(&specs(&["process.exec"])).expect("mapping");
        let mut items = vec![
            ResponseItem::FunctionCall {
                id: Some("fc_1".into()),
                call_id: "call_1".into(),
                name: "process.exec".into(),
                arguments: "{}".into(),
            },
            ResponseItem::FunctionCallOutput {
                call_id: "call_1".into(),
                output: "done".into(),
            },
        ];
        map_input_to_provider(&mut items);
        let ResponseItem::FunctionCall { name, call_id, .. } = &items[0] else {
            panic!("function call");
        };
        assert_ne!(name, "process.exec");
        assert_eq!(call_id, "call_1");
        names
            .map_output_to_internal(&mut items)
            .expect("reverse mapping");
        let ResponseItem::FunctionCall { name, call_id, .. } = &items[0] else {
            panic!("function call");
        };
        assert_eq!(name, "process.exec");
        assert_eq!(call_id, "call_1");
        assert!(matches!(
            &items[1],
            ResponseItem::FunctionCallOutput { call_id, .. } if call_id == "call_1"
        ));
    }
}
