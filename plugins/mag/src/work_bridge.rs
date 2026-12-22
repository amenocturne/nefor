//! The Lua work host behind [`WorkRun`]: work-host.lua in its own VM, one
//! work-run.lua per graph run.
//!
//! Lua never calls into the run while a call is in progress. A node's `done`
//! lands in its run's answer queue and becomes an [`Answer`] when the call
//! returns. Observation events and bus envelopes land, in emission order, in
//! the run's emit queue; when the call returns they go through the run's
//! [`RunServices`], ahead of anything the run emits in answer. Conversation
//! facts stay inside Lua.
//!
//! Values cross as JSON through mlua's serde bridge, as in `kernel.rs`: JSON
//! `null` becomes mlua's null sentinel, an absent optional field stays `nil`.
//! Tokens cross as integers.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fmt::Display;
use std::path::{Path, PathBuf};

use mlua::{FromLuaMulti, Function, IntoLuaMulti, Lua, LuaSerdeExt, Table, Value as LuaValue};
use serde_json::{Map, Value};

use crate::error::MagError;
use crate::graph::inventory::ActorRecord;
use crate::graph::kernel::RunServices;
use crate::graph::run::{Done, Fire, Output, Status, WorkHost};
use crate::graph::value::{DiscardToken, Observation, TypedArrival};
use crate::graph::work::{Admission, Answer, RunMeta, Settled, WorkRun, WorkRuns};
use crate::kernel::load_entry;

/// The work host's VM: the factory registry and every run's work.
pub(crate) struct WorkBridge {
    lua: Lua,
    entry: Table,
}

impl WorkBridge {
    /// Loads the work-host entry at `path` (`lua/mag-kernel/work-host.lua`)
    /// with the kernel's `nefor` surface.
    pub(crate) fn load(
        path: &Path,
        lua_trees: &[PathBuf],
        data_root: String,
    ) -> Result<Self, MagError> {
        let (lua, entry) = load_entry(path, lua_trees, data_root)?;
        Ok(Self { lua, entry })
    }

    /// Registers the factories only tests use, from `tests/lua`.
    #[cfg(test)]
    pub(crate) fn with_test_factories(self) -> Result<Self, MagError> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/lua");
        let package: Table = self.lua.globals().get("package")?;
        let path: String = package.get("path")?;
        package.set("path", format!("{}/?.lua;{path}", dir.display()))?;
        let registry: Table = self.entry.get("registry")?;
        let register: Function = registry.get("register")?;
        for module in ["stub", "collection-probe", "tool-result"] {
            let factory: Table = self
                .lua
                .load(format!("return require('{module}')"))
                .eval()?;
            let (_, error): (LuaValue, Option<String>) =
                register.call((registry.clone(), factory))?;
            if let Some(error) = error {
                return Err(mlua::Error::runtime(error).into());
            }
        }
        Ok(self)
    }

    pub(crate) fn has_factory(&self, name: &str) -> Result<bool, MagError> {
        let registry = self.entry.get::<Table>("registry")?;
        Ok(registry.get::<Table>("factories")?.contains_key(name)?)
    }

    /// The entry table's `name`, as `mag.hello` advertises it.
    pub(crate) fn name(&self) -> Option<String> {
        self.entry.get::<Option<String>>("name").ok().flatten()
    }

    /// The work-host Lua state, for tests that reach node code directly.
    #[cfg(test)]
    pub(crate) fn lua(&self) -> &Lua {
        &self.lua
    }

    /// Starts one run's work.
    pub(crate) fn new_run(
        &self,
        meta: &RunMeta,
        services: RunServices,
    ) -> Result<LuaWorkRun, MagError> {
        let lua = &self.lua;
        let table = lua.create_table()?;
        table.set("run_id", meta.run_id.as_str())?;
        table.set("scope", meta.scope.as_str())?;
        table.set("session_id", meta.session_id.as_deref())?;
        table.set("principal", meta.principal.as_deref())?;
        table.set("conversation_id", meta.conversation_id.as_deref())?;
        if let Some(snapshot) = &meta.model_snapshot {
            table.set("model_snapshot", lua.to_value(snapshot)?)?;
        }

        let answers = lua.create_table()?;
        let emits = lua.create_table()?;
        let callbacks = lua.create_table()?;
        let queue = answers.clone();
        callbacks.set(
            "done",
            lua.create_function(move |lua, (id, done): (String, Table)| {
                let entry = lua.create_table()?;
                entry.set("id", id)?;
                entry.set("done", done)?;
                queue.raw_push(entry)
            })?,
        )?;
        for channel in ["event", "bus"] {
            let emits = emits.clone();
            callbacks.set(
                channel,
                lua.create_function(move |lua, body: Table| {
                    let entry = lua.create_table()?;
                    entry.set(channel, body)?;
                    emits.raw_push(entry)
                })?,
            )?;
        }

        let collections = services.collections.clone();
        callbacks.set(
            "next_collection_seq",
            lua.create_function(move |_, ()| Ok(collections.next()))?,
        )?;

        let new_run: Function = self.entry.get("new_run")?;
        let run: Table = new_run.call((table, callbacks))?;
        Ok(LuaWorkRun {
            lua: lua.clone(),
            run,
            answers,
            emits,
            services,
            failure: RefCell::new(None),
        })
    }
}

impl WorkRuns for WorkBridge {
    type Run = LuaWorkRun;

    fn open(&mut self, meta: &RunMeta, services: RunServices) -> Result<LuaWorkRun, String> {
        self.new_run(meta, services)
            .map_err(|error| error.to_string())
    }
}

/// One run's work in the Lua work host.
pub(crate) struct LuaWorkRun {
    lua: Lua,
    run: Table,
    /// `{ id, done }` entries the run's nodes produced during the current call.
    answers: Table,
    /// `{ event = body }` and `{ bus = envelope }` entries, in emission order.
    emits: Table,
    services: RunServices,
    failure: RefCell<Option<String>>,
}

impl LuaWorkRun {
    /// Calls one of the run's functions, then hands what it emitted to the
    /// run's services.
    fn call<R: FromLuaMulti>(&self, name: &str, args: impl IntoLuaMulti) -> Result<R, MagError> {
        let called = self
            .run
            .get::<Function>(name)
            .and_then(|function| function.call(args));
        self.forward_emits();
        Ok(called?)
    }

    /// Events go out run-stamped, bus envelopes as Lua stamped them.
    fn forward_emits(&self) {
        let entries = match take_sequence(&self.emits) {
            Ok(entries) => entries,
            Err(error) => return self.fail(error),
        };
        for entry in entries {
            let LuaValue::Table(entry) = entry else {
                continue;
            };
            let forwarded = (|| {
                if let LuaValue::Table(body) = entry.get::<LuaValue>("event")? {
                    self.services
                        .observe(json_map(&self.lua, LuaValue::Table(body))?);
                } else if let LuaValue::Table(body) = entry.get::<LuaValue>("bus")? {
                    self.services
                        .bus(json_map(&self.lua, LuaValue::Table(body))?);
                }
                Ok::<(), MagError>(())
            })();
            if let Err(error) = forwarded {
                self.fail(error);
            }
        }
    }

    fn fail(&self, error: impl Display) {
        let message = error.to_string();
        tracing::error!(target: "mag::work", "{message}");
        self.failure.borrow_mut().get_or_insert(message);
    }

    fn settle<R: Default>(&self, result: Result<R, MagError>) -> R {
        result.unwrap_or_else(|error| {
            self.fail(error);
            R::default()
        })
    }

    /// The answers the last call produced.
    fn take_answers(&mut self) -> Vec<Answer> {
        let entries = match take_sequence(&self.answers) {
            Ok(entries) => entries,
            Err(error) => {
                self.fail(error);
                return Vec::new();
            }
        };
        let mut answers = Vec::with_capacity(entries.len());
        for entry in entries {
            match answer(&self.lua, entry) {
                Ok(answer) => answers.push(answer),
                Err(error) => self.fail(error),
            }
        }
        answers
    }

    /// Answers the run applies once the routing step in progress returns.
    fn defer_answers(&mut self) {
        let answers = self.take_answers();
        self.services
            .state
            .borrow_mut()
            .pending_answers
            .extend(answers);
    }

    /// The last call into `id`: its own answers go to `answers`, any other
    /// node's wait until the routing step in progress returns.
    fn answers_of(&mut self, id: &str, answers: &mut Vec<Done>) {
        for answer in self.take_answers() {
            if answer.node == id {
                answers.push(answer.done);
            } else {
                self.services
                    .state
                    .borrow_mut()
                    .pending_answers
                    .push(answer);
            }
        }
    }

    fn bus_call(&mut self, name: &str, body: &Map<String, Value>) -> Settled {
        let called = self
            .lua
            .to_value(body)
            .map_err(MagError::from)
            .and_then(|body| self.call::<(bool, Option<Table>)>(name, body));
        let (claimed, admissions) = self.settle(called);
        let admissions = admissions
            .map(|admissions| self.settle(parse_admissions(&self.lua, admissions)))
            .unwrap_or_default();
        Settled {
            claimed,
            answers: self.take_answers(),
            admissions,
        }
    }
}

impl WorkHost for LuaWorkRun {
    fn open(&mut self, record: &ActorRecord, answers: &mut Vec<Done>) -> Result<(), String> {
        let opened = record_table(&self.lua, record)
            .map_err(MagError::from)
            .and_then(|record| self.call::<(LuaValue, Option<String>)>("open", record));
        self.answers_of(&record.id, answers);
        match opened {
            Ok((LuaValue::Boolean(true), _)) => Ok(()),
            // Lua's `tostring(err)` of a constructor that returned nothing.
            Ok((_, error)) => Err(error.unwrap_or_else(|| "nil".to_owned())),
            Err(error) => Err(error.to_string()),
        }
    }

    fn external_sent(&mut self, body: &Map<String, Value>) {
        let Some(id) = body.get("node_id").and_then(Value::as_str) else {
            return;
        };
        match body.get("kind").and_then(Value::as_str) {
            Some("mag.model_turn") => {
                let input = &body["input"];
                let kind = input["constructor"].as_str();
                let value = &input["value"];
                let reason = match kind {
                    Some("Cancel") => value.as_str(),
                    Some("StopTurn") => value["reason"].as_str(),
                    _ => None,
                };
                self.settle(self.call::<()>(
                    "model_fire",
                    (
                        id,
                        body["firing_id"].as_str(),
                        kind,
                        value["turn_id"].as_str(),
                        reason,
                    ),
                ));
            }
            Some("graph.node.cancel") if body["reason"] == "retired" => {
                self.settle(self.call::<()>("model_retire", id));
            }
            _ => {}
        }
    }

    fn external_reply(
        &mut self,
        id: &str,
        firing: &str,
        output: &Value,
        metadata: &mut Option<Value>,
    ) -> Result<Vec<Answer>, String> {
        let wire = output["kind"].as_str();
        let kind = output["value"]["constructor"].as_str();
        let (group, error) = self
            .call::<(Option<String>, Option<String>)>(
                "external_reply",
                (
                    id,
                    firing,
                    wire,
                    kind,
                    metadata
                        .as_ref()
                        .map(|data| self.lua.to_value(data))
                        .transpose()
                        .map_err(|e| e.to_string())?,
                ),
            )
            .map_err(|e| e.to_string())?;
        if let Some(error) = error {
            return Err(error);
        }
        if let (Some(data), Some(group)) = (metadata.as_mut(), group) {
            data["cancel_group"] = Value::String(group);
        } else {
            *metadata = None;
        }
        Ok(self.take_answers())
    }

    fn fire(&mut self, id: &str, firing_id: &str, fire: &Fire, answers: &mut Vec<Done>) {
        let fired = activation_table(&self.lua, firing_id, fire)
            .map_err(MagError::from)
            .and_then(|activation| self.call::<bool>("fire", (id, activation)));
        self.settle(fired);
        self.answers_of(id, answers);
    }

    fn resume(&mut self, id: &str, firing_id: &str, message: &Value, answers: &mut Vec<Done>) {
        let resumed = resume_table(&self.lua, firing_id, message)
            .map_err(MagError::from)
            .and_then(|activation| self.call::<bool>("fire", (id, activation)));
        self.settle(resumed);
        self.answers_of(id, answers);
    }

    fn kill(&mut self, id: &str) {
        let killed = self.call::<()>("kill", id);
        self.settle(killed);
        self.defer_answers();
    }
}

impl WorkRun for LuaWorkRun {
    fn discard_tool_batch(&mut self, token: DiscardToken, reason: &str, answers: &mut Vec<Answer>) {
        let dropped = self.call::<()>("dropped", (token.0, reason));
        self.settle(dropped);
        answers.extend(self.take_answers());
    }

    fn consumed_outputs(&mut self, consumed: &BTreeSet<(String, String)>) {
        let passed = (|| {
            let list = self.lua.create_table()?;
            for (id, wire) in consumed {
                let output = self.lua.create_table()?;
                output.set("id", id.as_str())?;
                output.set("wire", wire.as_str())?;
                list.raw_push(output)?;
            }
            self.call::<()>("consumed_outputs", list)
        })();
        self.settle(passed);
    }

    fn interrupt(&mut self, failure: &str, answers: &mut Vec<Answer>) -> u64 {
        let interrupted = self.call::<u64>("interrupt", failure);
        let settled = self.settle(interrupted);
        answers.extend(self.take_answers());
        settled
    }

    fn bus_observation(&mut self, observation: &Map<String, Value>) -> Settled {
        let called = self
            .lua
            .to_value(observation)
            .map_err(MagError::from)
            .and_then(|observation| self.call::<bool>("bus_observation", observation));
        Settled {
            claimed: self.settle(called),
            answers: self.take_answers(),
            admissions: Vec::new(),
        }
    }

    fn bus_response(&mut self, response: &Map<String, Value>) -> Settled {
        self.bus_call("bus_response", response)
    }

    fn bus_deferred_reply(&mut self, reply: &Map<String, Value>) -> Settled {
        self.bus_call("bus_deferred_reply", reply)
    }

    fn event(&mut self, from: &str, body: &Map<String, Value>, answers: &mut Vec<Answer>) -> bool {
        let claimed = self
            .lua
            .to_value(body)
            .map_err(MagError::from)
            .and_then(|body| self.call::<bool>("event", (from, body)));
        let claimed = self.settle(claimed);
        answers.extend(self.take_answers());
        claimed
    }

    fn pump(&mut self, answers: &mut Vec<Answer>) {
        let pumped = self.call::<()>("pump", ());
        self.settle(pumped);
        answers.extend(self.take_answers());
    }

    fn image_bindings(&self) -> Value {
        let bindings = self
            .call::<LuaValue>("image_bindings", ())
            .and_then(|bindings| {
                self.lua
                    .from_value::<Value>(bindings)
                    .map_err(MagError::from)
            });
        match self.settle(bindings) {
            // An empty Lua table: no occurrence was bound.
            Value::Array(items) if items.is_empty() => Value::Object(Map::new()),
            Value::Null => Value::Object(Map::new()),
            bindings => bindings,
        }
    }

    fn with_replies(&self, result: &Value) -> Value {
        let replied = self
            .lua
            .to_value(result)
            .map_err(MagError::from)
            .and_then(|result| self.call::<LuaValue>("with_replies", result))
            .and_then(|result| self.lua.from_value(result).map_err(MagError::from));
        self.settle(replied)
    }

    fn take_failure(&mut self) -> Option<String> {
        self.failure.borrow_mut().take()
    }
}

/// The values of a Lua sequence, leaving it empty.
fn take_sequence(table: &Table) -> mlua::Result<Vec<LuaValue>> {
    let values = table
        .clone()
        .sequence_values::<LuaValue>()
        .collect::<mlua::Result<Vec<_>>>()?;
    for index in 1..=values.len() {
        table.raw_set(index, LuaValue::Nil)?;
    }
    Ok(values)
}

fn json_map(lua: &Lua, value: LuaValue) -> Result<Map<String, Value>, MagError> {
    match lua.from_value::<Value>(value)? {
        Value::Object(map) => Ok(map),
        // An empty Lua table reads as an empty list.
        Value::Array(items) if items.is_empty() => Ok(Map::new()),
        other => {
            Err(mlua::Error::runtime(format!("expected a table of fields, got {other}")).into())
        }
    }
}

fn optional_json(lua: &Lua, value: LuaValue) -> Result<Option<Value>, MagError> {
    match value {
        LuaValue::Nil => Ok(None),
        value => Ok(Some(lua.from_value(value)?)),
    }
}

/// A resumed node's firing: its owner's result, with no arrival.
fn resume_table(lua: &Lua, firing_id: &str, message: &Value) -> mlua::Result<Table> {
    let entry = lua.create_table()?;
    entry.set("from", "mag.owner-result")?;
    entry.set("message", lua.to_value(message)?)?;
    let messages = lua.create_table()?;
    messages.set_metatable(Some(lua.array_metatable()));
    messages.raw_push(entry)?;
    let activation = lua.create_table()?;
    activation.set("firing_id", firing_id)?;
    activation.set("messages", messages)?;
    Ok(activation)
}

/// `{ id, done }` from the run's `done` callback.
fn answer(lua: &Lua, entry: LuaValue) -> Result<Answer, MagError> {
    let LuaValue::Table(entry) = entry else {
        return Err(mlua::Error::runtime("malformed answer entry").into());
    };
    let node: String = entry.get("id")?;
    let done: Table = entry.get("done")?;
    Ok(Answer {
        node,
        done: done_from_lua(lua, &done)?,
    })
}

/// work.lua's `{ firing_id?, status, failure?, value?, outputs }`. A status
/// other than exactly "ok" or "failed", or none, is a host failure.
fn done_from_lua(lua: &Lua, done: &Table) -> Result<Done, MagError> {
    let status = match done.get::<Option<String>>("status")?.as_deref() {
        Some("ok") => Status::Ok,
        Some("failed") => Status::Failed {
            failure: done.get("failure")?,
            value: optional_json(lua, done.get("value")?)?,
        },
        Some(other) => {
            return Err(mlua::Error::runtime(format!("a done has unknown status {other:?}")).into())
        }
        None => return Err(mlua::Error::runtime("a done carries no status").into()),
    };
    let mut outputs = Vec::new();
    if let Some(list) = done.get::<Option<Table>>("outputs")? {
        for output in list.sequence_values::<Table>() {
            let output = output?;
            let message = optional_json(lua, output.get("message")?)?
                .unwrap_or_else(|| Value::Object(Map::new()));
            let mut routed = Output::new(message);
            routed.observation = match output.get::<LuaValue>("observation")? {
                LuaValue::Nil => None,
                observation => Some(Observation::new(json_map(lua, observation)?)),
            };
            routed.discard_tool_batch = output
                .get::<Option<u64>>("discard_tool_batch")?
                .map(DiscardToken);
            outputs.push(routed);
        }
    }
    Ok(Done {
        firing_id: done.get("firing_id")?,
        status,
        outputs,
    })
}

fn parse_admissions(lua: &Lua, admissions: Table) -> Result<Vec<Admission>, MagError> {
    let mut out = Vec::new();
    for admission in admissions.sequence_values::<Table>() {
        let admission = admission?;
        out.push(Admission {
            reply_id: admission.get("id")?,
            actor: admission.get("actor")?,
            value: optional_json(lua, admission.get("value")?)?.unwrap_or(Value::Null),
        });
    }
    Ok(out)
}

/// The inventory record the way work.lua reads it.
fn record_table(lua: &Lua, record: &ActorRecord) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    table.set("id", record.id.as_str())?;
    table.set("factory", record.factory.as_str())?;
    table.set("params", lua.to_value(&record.params)?)?;
    table.set("type_arguments", lua.to_value(&record.type_arguments)?)?;
    if let Some(input) = &record.input {
        table.set("input", lua.to_value(input)?)?;
    }
    if let Some(outputs) = &record.outputs {
        table.set("outputs", lua.to_value(outputs)?)?;
    }
    table.set("semantic_strict", record.semantic_strict)?;
    table.set("state", record.state().as_str())?;
    Ok(table)
}

/// The activation a factory's `deliver` receives.
fn activation_table(lua: &Lua, firing_id: &str, fire: &Fire) -> mlua::Result<Table> {
    let messages = lua.create_table()?;
    messages.set_metatable(Some(lua.array_metatable()));
    for message in &fire.activation.messages {
        // One Lua value: the message and its arrival's payload are the same
        // table, as they are in the Lua runtime.
        let payload = lua.to_value(&message.message)?;
        let entry = lua.create_table()?;
        entry.set("from", message.from.as_deref())?;
        entry.set("tag", message.tag.as_str())?;
        entry.set("message", payload.clone())?;
        entry.set("arrival", arrival_table(lua, &message.arrival, payload)?)?;
        messages.raw_push(entry)?;
    }
    let activation = lua.create_table()?;
    activation.set("firing_id", firing_id)?;
    activation.set("observed_port", fire.port.as_str())?;
    activation.set("shape", fire.activation.shape.as_str())?;
    activation.set("whole", fire.activation.whole)?;
    activation.set("messages", messages)?;
    Ok(activation)
}

/// The arrival record a factory reads, tokens included.
fn arrival_table(lua: &Lua, arrival: &TypedArrival, payload: LuaValue) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    table.set("arrival_id", arrival.arrival_id.as_str())?;
    table.set("from", arrival.from.as_deref())?;
    table.set("edge_id", arrival.edge_id.as_deref())?;
    table.set("type_id", arrival.type_id.as_str())?;
    table.set("type", lua.to_value(&arrival.r#type)?)?;
    table.set("declared_type_id", arrival.declared_type_id.as_str())?;
    table.set("declared_type", lua.to_value(&arrival.declared_type)?)?;
    table.set("constructor_id", arrival.constructor_id.as_deref())?;
    table.set("protocol_wire", arrival.protocol_wire.as_str())?;
    table.set("product_position", arrival.product_position)?;
    table.set("payload", payload)?;
    if let Some(observation) = &arrival.observation {
        table.set("observation", lua.to_value(observation.fields())?)?;
    }
    if let Some(metadata) = &arrival.control_metadata {
        table.set("control_metadata", lua.to_value(metadata)?)?;
    }
    table.set("collection_seq", arrival.collection_seq)?;
    if let Some(token) = arrival.transport.discard_tool_batch {
        table.set("discard_tool_batch", token.0)?;
    }
    Ok(table)
}

#[cfg(test)]
#[path = "work_bridge/tests.rs"]
mod tests;
