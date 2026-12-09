//! The actor inventory and the fold over graph modifications.
//!
//! One run holds one inventory: a map from actor id to its record. Each
//! modification is validated as a whole and then applied: spawns, then kills.
//! Every id moves `never-existed -> alive -> dead`, each step at most once, so
//! a spawn of a known id and a kill of a dead or unknown id are logged no-ops,
//! not rejections.
//!
//! Construction is not the fold's concern: a spawn only registers the spec.
//! Routes and initial messages belong to topology; a modification reaching the
//! inventory carries actors and kills only.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::Value;

use super::plain::{dense, is_table, items, plain_equal, text};
use super::registry::Registry;

/// Where an id is in its lifecycle. Absence from the inventory is
/// [`Lifecycle::NeverExisted`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lifecycle {
    NeverExisted,
    Alive,
    Dead,
}

impl Lifecycle {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Lifecycle::NeverExisted => "never-existed",
            Lifecycle::Alive => "alive",
            Lifecycle::Dead => "dead",
        }
    }
}

/// The part of a spawn that decides whether a repeated spawn is the same one.
/// Run-owned topology and the id itself are excluded.
#[derive(Debug, Clone)]
struct Spec {
    factory: String,
    type_arguments: Value,
    input: Option<Value>,
    outputs: Option<Value>,
    params: Value,
}

impl Spec {
    fn same(&self, other: &Spec) -> bool {
        fn optional(left: &Option<Value>, right: &Option<Value>) -> bool {
            match (left, right) {
                (Some(a), Some(b)) => plain_equal(a, b),
                (None, None) => true,
                _ => false,
            }
        }
        self.factory == other.factory
            && plain_equal(&self.type_arguments, &other.type_arguments)
            && optional(&self.input, &other.input)
            && optional(&self.outputs, &other.outputs)
            && plain_equal(&self.params, &other.params)
    }
}

/// One registered actor. Dead records stay as tombstones so an id can never
/// be spawned again in the same run.
#[derive(Debug, Clone)]
pub(crate) struct ActorRecord {
    pub(crate) id: String,
    pub(crate) factory: String,
    pub(crate) params: Value,
    pub(crate) type_arguments: Value,
    pub(crate) input: Option<Value>,
    pub(crate) outputs: Option<Value>,
    pub(crate) semantic_strict: bool,
    spec: Spec,
    operation_collection_seq: Option<u64>,
    state: Lifecycle,
}

impl ActorRecord {
    pub(crate) fn state(&self) -> Lifecycle {
        self.state
    }

    /// The comparable spec, as `mag.actor_spawned` publishes it: factory,
    /// type arguments, ports when declared, and params.
    pub(crate) fn spec(&self) -> Value {
        let mut spec = serde_json::Map::new();
        spec.insert("factory".into(), Value::String(self.spec.factory.clone()));
        spec.insert("type_arguments".into(), self.spec.type_arguments.clone());
        if let Some(input) = &self.spec.input {
            spec.insert("input".into(), input.clone());
        }
        if let Some(outputs) = &self.spec.outputs {
            spec.insert("outputs".into(), outputs.clone());
        }
        spec.insert("params".into(), self.spec.params.clone());
        Value::Object(spec)
    }

    /// The private operation collection sequence a structural node is
    /// constructed with, until it is taken or the actor dies.
    pub(crate) fn operation_collection_seq(&self) -> Option<u64> {
        self.operation_collection_seq
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LogLevel {
    Info,
    Warn,
    Error,
}

/// What the fold tells the rest of the run. Every method defaults to doing
/// nothing. The hooks are passed to each [`Inventory::apply`] call rather than
/// stored, so the inventory and the router that reacts to kills can be built
/// in any order.
pub(crate) trait InventoryHooks {
    fn log(&mut self, _level: LogLevel, _message: &str) {}

    /// A fresh id was registered. Runs inside the spawn pass, before any later
    /// spawn of the same modification, so observers can publish the spawn
    /// before anything can fire the actor.
    fn spawned(&mut self, _record: &ActorRecord) {}

    /// A live actor died. The router drops its instance and slots here.
    fn killed(&mut self, _id: &str) {}
}

/// Hooks that ignore everything.
pub(crate) struct NoHooks;

impl InventoryHooks for NoHooks {}

/// A modification the fold refused; the inventory is unchanged.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub(crate) struct Rejected(pub(crate) String);

pub(crate) struct Inventory<'r> {
    actors: BTreeMap<String, ActorRecord>,
    registry: Option<&'r Registry>,
}

impl<'r> Inventory<'r> {
    /// An empty inventory. With a registry, every spawn is checked against
    /// its factory contract; without one that check is skipped.
    pub(crate) fn new(registry: Option<&'r Registry>) -> Self {
        Inventory {
            actors: BTreeMap::new(),
            registry,
        }
    }

    /// Validates `modification` and, when it is valid, applies it. Returns
    /// the ids this modification created. `before_execute` runs after
    /// validation and immediately before the first lifecycle change, so
    /// observers can publish facts that must precede spawn events without
    /// publishing them for rejected modifications. `index_sequences` gives a
    /// spawned actor its private operation collection sequence.
    pub(crate) fn apply(
        &mut self,
        modification: &Value,
        index_sequences: &HashMap<String, u64>,
        hooks: &mut dyn InventoryHooks,
        before_execute: impl FnOnce(),
    ) -> Result<BTreeSet<String>, Rejected> {
        if let Err(error) = self.validate(modification) {
            hooks.log(LogLevel::Error, &format!("modification rejected: {error}"));
            return Err(Rejected(error));
        }
        before_execute();
        let mut created = BTreeSet::new();
        for actor in items(modification.get("actors")) {
            if self.spawn(actor, index_sequences, hooks) {
                if let Some(id) = actor.get("id").and_then(Value::as_str) {
                    created.insert(id.to_owned());
                }
            }
        }
        for id in items(modification.get("kills")) {
            if let Some(id) = id.as_str() {
                self.kill(id, hooks);
            }
        }
        Ok(created)
    }

    pub(crate) fn state_of(&self, id: &str) -> Lifecycle {
        self.actors
            .get(id)
            .map_or(Lifecycle::NeverExisted, |record| record.state)
    }

    pub(crate) fn get(&self, id: &str) -> Option<&ActorRecord> {
        self.actors.get(id)
    }

    /// Takes the private operation collection sequence at lazy construction.
    /// It is handed out once; later calls return `None`.
    pub(crate) fn take_operation_collection_seq(&mut self, id: &str) -> Option<u64> {
        self.actors
            .get_mut(id)
            .and_then(|record| record.operation_collection_seq.take())
    }

    /// Every record, tombstones included.
    pub(crate) fn records(&self) -> impl Iterator<Item = &ActorRecord> {
        self.actors.values()
    }

    fn validate(&self, modification: &Value) -> Result<(), String> {
        let Value::Object(fields) = modification else {
            return Err("modification is not a table".into());
        };
        if fields.contains_key("rules") {
            return Err("rules are not a supported modification field".into());
        }
        if fields.contains_key("messages") {
            return Err("messages are not a supported modification field".into());
        }
        if fields.get("actors").is_some_and(|actors| !dense(actors)) {
            return Err("actors must be an array".into());
        }
        if fields.get("kills").is_some_and(|kills| !dense(kills)) {
            return Err("kills must be an array".into());
        }
        let mut spawned = BTreeSet::new();
        for (index, actor) in items(fields.get("actors")).iter().enumerate() {
            let id = validate_actor_shape(actor, index + 1)?;
            if !spawned.insert(id) {
                return Err(format!(
                    "id collision: '{id}' spawned twice in one modification"
                ));
            }
        }
        for (index, id) in items(fields.get("kills")).iter().enumerate() {
            if text(Some(id)).is_none() {
                return Err(format!("kills[{}] is not an id string", index + 1));
            }
        }
        if let Some(registry) = self.registry {
            if let Err(errors) = registry.validate_modification(modification) {
                return Err(errors.join("; "));
            }
        }
        Ok(())
    }

    fn spawn(
        &mut self,
        actor: &Value,
        index_sequences: &HashMap<String, u64>,
        hooks: &mut dyn InventoryHooks,
    ) -> bool {
        let Some(id) = actor.get("id").and_then(Value::as_str) else {
            return false;
        };
        let spec = spec_of(actor);
        if let Some(existing) = self.actors.get(id) {
            match existing.state {
                Lifecycle::Alive if existing.spec.same(&spec) => hooks.log(
                    LogLevel::Info,
                    &format!("spawn no-op: '{id}' already alive (identical spec)"),
                ),
                Lifecycle::Alive => hooks.log(
                    LogLevel::Warn,
                    &format!("spawn no-op: '{id}' already alive with a different spec"),
                ),
                Lifecycle::Dead | Lifecycle::NeverExisted => hooks.log(
                    LogLevel::Warn,
                    &format!("spawn no-op: '{id}' is dead and cannot be respawned"),
                ),
            }
            return false;
        }
        let record = ActorRecord {
            id: id.to_owned(),
            factory: spec.factory.clone(),
            params: spec.params.clone(),
            type_arguments: spec.type_arguments.clone(),
            input: spec.input.clone(),
            outputs: spec.outputs.clone(),
            semantic_strict: actor.get("semantic_strict") == Some(&Value::Bool(true)),
            spec,
            operation_collection_seq: index_sequences.get(id).copied(),
            state: Lifecycle::Alive,
        };
        hooks.spawned(&record);
        self.actors.insert(id.to_owned(), record);
        true
    }

    fn kill(&mut self, id: &str, hooks: &mut dyn InventoryHooks) {
        let Some(record) = self.actors.get_mut(id) else {
            hooks.log(LogLevel::Warn, &format!("kill no-op: '{id}' never existed"));
            return;
        };
        if record.state == Lifecycle::Dead {
            hooks.log(LogLevel::Info, &format!("kill no-op: '{id}' already dead"));
            return;
        }
        record.operation_collection_seq = None;
        record.state = Lifecycle::Dead;
        hooks.killed(id);
    }
}

fn validate_actor_shape(actor: &Value, index: usize) -> Result<&str, String> {
    if !is_table(actor) {
        return Err(format!("actors[{index}] is not a table"));
    }
    let Some(id) = text(actor.get("id")) else {
        return Err(format!("actors[{index}] missing string id"));
    };
    if text(actor.get("factory")).is_none() {
        return Err(format!("actor '{id}' missing string factory"));
    }
    if !actor.get("type_arguments").is_some_and(dense) {
        return Err(format!("actor '{id}' type_arguments must be a dense list"));
    }
    if actor.get("params").is_some_and(|params| !is_table(params)) {
        return Err(format!("actor '{id}' params must be a table"));
    }
    Ok(id)
}

fn spec_of(actor: &Value) -> Spec {
    Spec {
        factory: actor
            .get("factory")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        type_arguments: actor.get("type_arguments").cloned().unwrap_or(Value::Null),
        input: actor.get("input").cloned(),
        outputs: actor.get("outputs").cloned(),
        params: actor
            .get("params")
            .cloned()
            .unwrap_or_else(|| Value::Object(Default::default())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[derive(Default)]
    struct Recorder {
        info: Vec<String>,
        warn: Vec<String>,
        error: Vec<String>,
        spawned: Vec<String>,
        killed: Vec<String>,
    }

    impl InventoryHooks for Recorder {
        fn log(&mut self, level: LogLevel, message: &str) {
            let bucket = match level {
                LogLevel::Info => &mut self.info,
                LogLevel::Warn => &mut self.warn,
                LogLevel::Error => &mut self.error,
            };
            bucket.push(message.to_owned());
        }
        fn spawned(&mut self, record: &ActorRecord) {
            self.spawned.push(record.id.clone());
        }
        fn killed(&mut self, id: &str) {
            self.killed.push(id.to_owned());
        }
    }

    fn actor(id: &str, factory: &str, params: Value) -> Value {
        json!({"id": id, "factory": factory, "type_arguments": [], "params": params})
    }

    fn apply(
        inventory: &mut Inventory<'_>,
        hooks: &mut Recorder,
        modification: Value,
    ) -> Result<BTreeSet<String>, Rejected> {
        inventory.apply(&modification, &HashMap::new(), hooks, || {})
    }

    #[test]
    fn normal_apply_registers_alive_actors() {
        let mut inventory = Inventory::new(None);
        let mut hooks = Recorder::default();
        let created = apply(
            &mut inventory,
            &mut hooks,
            json!({"actors": [
                actor("docs-explorer.entry", "adapter", json!({"seed": "provider-in"})),
                actor("docs-explorer.llm", "llm", json!({"model": "opus"})),
            ], "kills": []}),
        )
        .unwrap();
        assert_eq!(created.len(), 2);
        assert_eq!(inventory.state_of("docs-explorer.entry"), Lifecycle::Alive);
        assert_eq!(inventory.state_of("docs-explorer.llm"), Lifecycle::Alive);
        assert_eq!(inventory.state_of("nobody"), Lifecycle::NeverExisted);
        assert_eq!(
            inventory.get("docs-explorer.entry").unwrap().factory,
            "adapter"
        );
        assert_eq!(hooks.spawned, ["docs-explorer.entry", "docs-explorer.llm"]);
    }

    #[test]
    fn identical_duplicate_spawn_is_an_info_no_op() {
        let mut inventory = Inventory::new(None);
        let mut hooks = Recorder::default();
        let spec = json!({"actors": [actor("a", "llm", json!({"model": "opus"}))]});
        apply(&mut inventory, &mut hooks, spec.clone()).unwrap();
        let created = apply(&mut inventory, &mut hooks, spec).unwrap();
        assert!(created.is_empty());
        assert_eq!(inventory.state_of("a"), Lifecycle::Alive);
        assert_eq!(hooks.info.len(), 1);
        assert!(hooks.warn.is_empty());
        assert!(hooks.info[0].contains("identical spec"));
    }

    #[test]
    fn different_duplicate_spawn_warns_and_keeps_the_original() {
        let mut inventory = Inventory::new(None);
        let mut hooks = Recorder::default();
        apply(
            &mut inventory,
            &mut hooks,
            json!({"actors": [actor("a", "llm", json!({"model": "opus"}))]}),
        )
        .unwrap();
        apply(
            &mut inventory,
            &mut hooks,
            json!({"actors": [actor("a", "llm", json!({"model": "haiku"}))]}),
        )
        .unwrap();
        assert_eq!(inventory.state_of("a"), Lifecycle::Alive);
        assert_eq!(inventory.get("a").unwrap().params["model"], "opus");
        assert_eq!(hooks.warn.len(), 1);
        assert!(hooks.info.is_empty());
    }

    #[test]
    fn kill_on_dead_is_an_info_no_op() {
        let mut inventory = Inventory::new(None);
        let mut hooks = Recorder::default();
        apply(
            &mut inventory,
            &mut hooks,
            json!({"actors": [actor("a", "llm", json!({}))]}),
        )
        .unwrap();
        apply(&mut inventory, &mut hooks, json!({"kills": ["a"]})).unwrap();
        assert_eq!(inventory.state_of("a"), Lifecycle::Dead);
        apply(&mut inventory, &mut hooks, json!({"kills": ["a"]})).unwrap();
        assert_eq!(inventory.state_of("a"), Lifecycle::Dead);
        assert_eq!(hooks.info.len(), 1);
        assert!(hooks.info[0].contains("already dead"));
        assert_eq!(hooks.killed, ["a"]);
    }

    #[test]
    fn kill_of_an_unknown_id_warns() {
        let mut inventory = Inventory::new(None);
        let mut hooks = Recorder::default();
        apply(&mut inventory, &mut hooks, json!({"kills": ["ghost"]})).unwrap();
        assert_eq!(hooks.warn, ["kill no-op: 'ghost' never existed"]);
        assert!(hooks.killed.is_empty());
    }

    #[test]
    fn spawn_cannot_revive_a_dead_id() {
        let mut inventory = Inventory::new(None);
        let mut hooks = Recorder::default();
        let spawn = json!({"actors": [actor("a", "llm", json!({}))]});
        apply(&mut inventory, &mut hooks, spawn.clone()).unwrap();
        apply(&mut inventory, &mut hooks, json!({"kills": ["a"]})).unwrap();
        apply(&mut inventory, &mut hooks, spawn).unwrap();
        assert_eq!(inventory.state_of("a"), Lifecycle::Dead);
        assert_eq!(hooks.warn.len(), 1);
    }

    #[test]
    fn id_collision_in_one_modification_is_rejected() {
        let mut inventory = Inventory::new(None);
        let mut hooks = Recorder::default();
        let error = apply(
            &mut inventory,
            &mut hooks,
            json!({"actors": [actor("dup", "llm", json!({})), actor("dup", "adapter", json!({}))]}),
        )
        .unwrap_err();
        assert!(error.0.contains("id collision"));
        assert_eq!(inventory.state_of("dup"), Lifecycle::NeverExisted);
        assert_eq!(hooks.error.len(), 1);
    }

    #[test]
    fn rules_and_messages_are_rejected() {
        let mut inventory = Inventory::new(None);
        let mut hooks = Recorder::default();
        let rules = apply(
            &mut inventory,
            &mut hooks,
            json!({"actors": [actor("a", "llm", json!({}))], "rules": [{"on": "a", "fn": "handle"}]}),
        )
        .unwrap_err();
        assert!(rules.0.contains("not a supported modification field"));
        let messages = apply(
            &mut inventory,
            &mut hooks,
            json!({"actors": [actor("a", "llm", json!({}))], "messages": [{"to": "a"}]}),
        )
        .unwrap_err();
        assert!(messages.0.contains("not a supported modification field"));
        assert_eq!(inventory.state_of("a"), Lifecycle::NeverExisted);
        let ok = apply(
            &mut inventory,
            &mut hooks,
            json!({"actors": [actor("c", "llm", json!({}))]}),
        );
        assert!(ok.is_ok(), "the run continues after a rejection");
    }

    #[test]
    fn malformed_shapes_are_rejected() {
        let mut inventory = Inventory::new(None);
        let mut hooks = Recorder::default();
        let missing =
            apply(&mut inventory, &mut hooks, json!({"actors": [{"id": "x"}]})).unwrap_err();
        assert_eq!(missing.0, "actor 'x' missing string factory");
        let params = apply(
            &mut inventory,
            &mut hooks,
            json!({"actors": [actor("y", "llm", json!("invalid"))]}),
        )
        .unwrap_err();
        assert_eq!(params.0, "actor 'y' params must be a table");
        let not_table = apply(&mut inventory, &mut hooks, json!({"actors": [3]})).unwrap_err();
        assert_eq!(not_table.0, "actors[1] is not a table");
        let kills = apply(&mut inventory, &mut hooks, json!({"kills": [""]})).unwrap_err();
        assert_eq!(kills.0, "kills[1] is not an id string");
        let shape = apply(&mut inventory, &mut hooks, json!({"actors": {"a": 1}})).unwrap_err();
        assert_eq!(shape.0, "actors must be an array");
    }

    #[test]
    fn before_execute_runs_only_for_accepted_modifications() {
        let mut inventory = Inventory::new(None);
        let mut hooks = Recorder::default();
        let mut ran = 0;
        let _ = inventory.apply(
            &json!({"actors": [{"id": "x"}]}),
            &HashMap::new(),
            &mut hooks,
            || ran += 1,
        );
        assert_eq!(ran, 0);
        inventory
            .apply(
                &json!({"actors": [actor("x", "f", json!({}))]}),
                &HashMap::new(),
                &mut hooks,
                || ran += 1,
            )
            .unwrap();
        assert_eq!(ran, 1);
    }

    #[test]
    fn operation_collection_sequences_are_taken_once_and_dropped_on_kill() {
        let mut inventory = Inventory::new(None);
        let mut hooks = Recorder::default();
        let sequences = HashMap::from([("indexed".to_owned(), 19), ("killed".to_owned(), 4)]);
        inventory
            .apply(
                &json!({"actors": [
                    actor("plain", "f", json!({})),
                    actor("indexed", "dynamic-index", json!({})),
                    actor("killed", "dynamic-index", json!({})),
                ]}),
                &sequences,
                &mut hooks,
                || {},
            )
            .unwrap();
        assert_eq!(inventory.take_operation_collection_seq("plain"), None);
        assert_eq!(inventory.take_operation_collection_seq("indexed"), Some(19));
        assert_eq!(inventory.take_operation_collection_seq("indexed"), None);
        apply(&mut inventory, &mut hooks, json!({"kills": ["killed"]})).unwrap();
        assert_eq!(inventory.take_operation_collection_seq("killed"), None);
    }
}
