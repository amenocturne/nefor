use serde_json::{Map, Value};

/// A run's identity, as the host supplied it at `begin_run`.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct RunMeta {
    pub(crate) run_id: String,
    /// `r<K>`: the prefix of every wire id the run puts on the shared bus.
    pub(crate) scope: String,
    pub(crate) parent_run_id: Option<String>,
    pub(crate) run_name: Option<String>,
    pub(crate) session_id: Option<String>,
    pub(crate) principal: Option<String>,
    pub(crate) conversation_id: Option<String>,
    pub(crate) model_snapshot: Option<Value>,
}

impl RunMeta {
    pub(super) fn fire_context(&self) -> Map<String, Value> {
        let mut context = Map::new();
        context.insert("scope".into(), Value::String(self.scope.clone()));
        for (key, value) in [
            ("session_id", &self.session_id),
            ("conversation_id", &self.conversation_id),
            ("principal", &self.principal),
        ] {
            if let Some(value) = value {
                context.insert(key.into(), Value::String(value.clone()));
            }
        }
        if let Some(snapshot) = &self.model_snapshot {
            context.insert("model_snapshot".into(), snapshot.clone());
        }
        context
    }
}
