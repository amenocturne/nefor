//! Names of tools. Those of nefor can have dots and any letters. ChatGPT takes only
//! `[A-Za-z0-9_-]`, and 64 of them at most, so any other name is replaced by a hash of it.
//! The new name depends on nothing else: a call of a past turn can always be sent, also when
//! its tool isn't in the request.

use std::collections::HashMap;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub(crate) fn wire_name(name: &str) -> String {
    let allowed = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-';
    if (1..=64).contains(&name.len()) && name.bytes().all(allowed) {
        return name.to_owned();
    }
    let hash = format!("{:x}", Sha256::digest(name));
    format!("__nefor_{}", &hash[..56])
}

/// The tools of a request as the service takes them, and their names by the ones it knows.
pub(crate) fn read(asked: &Value) -> Result<(Vec<Value>, HashMap<String, String>), String> {
    let mut names = HashMap::new();
    let mut tools = Vec::new();
    for tool in asked["tools"].as_array().into_iter().flatten() {
        let field = |name: &str| tool[name].as_str().unwrap_or_default();
        let name = field("name");
        let wire = wire_name(name);
        if names.insert(wire.clone(), name.to_owned()).is_some() {
            return Err(format!("two tools of the request are called `{name}`"));
        }
        tools.push(json!({
            "type": "function",
            "name": wire,
            "description": field("description"),
            "parameters": tool.get("parameters").unwrap_or(&json!({})),
            // Whoever runs a tool checks its arguments.
            "strict": false,
        }));
    }
    Ok((tools, names))
}
