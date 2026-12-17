//! Include with `#[path = "support/stock_turn.rs"] mod stock_turn;` alongside
//! canonical_conversation and canonical_conversation_service. Keep one actor
//! per MAG process, sharing its canonical peer (including lead creation).
use crate::canonical_conversation_service::CanonicalConversation;
use mlua::{Function, LuaSerdeExt, Table, Value as LuaValue};
use serde_json::{Map, Value};

pub(crate) struct StockTurn {
    receive: Function,
}

impl StockTurn {
    /// Pass the registered specs advertised to the gate, each with its owner.
    /// Request-local tools belong to the firing, not this catalog.
    pub(crate) fn new(peer: &CanonicalConversation, specs: &[Value]) -> Self {
        let lua = &peer.lua;
        let package: Table = lua.globals().get("package").unwrap();
        let current: String = package.get("path").unwrap();
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/nefor-agent");
        package
            .set("path", format!("{root}/?.lua;{root}/?/init.lua;{current}"))
            .unwrap();
        let build: Function = lua.load(include_str!("stock_turn.lua")).eval().unwrap();
        let install: Function = lua.globals().get("canonical_stock_install").unwrap();
        let receive = install
            .call((build, lua.to_value(&specs).unwrap(), peer.translator))
            .unwrap();
        Self { receive }
    }

    /// Supply MAG fires, signals and cancels, and manager-relayed provider
    /// replies. Each row includes the visible `event`, optionally a resolved
    /// `done` message (`from` and `body`) to send to MAG or `delivered` native provider bodies.
    /// Manager receipts are already consumed; never service these rows again.
    pub(crate) fn step(
        &self,
        peer: &CanonicalConversation,
        source: &str,
        body: &Map<String, Value>,
    ) -> Vec<Value> {
        let lua = &peer.lua;
        let rows: LuaValue = self
            .receive
            .call((source, lua.to_value(body).unwrap()))
            .unwrap();
        lua.from_value(rows).unwrap()
    }
}
