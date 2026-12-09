use mlua::{Lua, LuaSerdeExt, Table};
use std::path::PathBuf;

fn harness() -> Lua {
    let lua = Lua::new();
    let package: Table = lua.globals().get("package").unwrap();
    let current: String = package.get("path").unwrap();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("lua/mag-kernel");
    let shared = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../lua");
    package
        .set(
            "path",
            format!(
                "{0}/?.lua;{0}/?/init.lua;{1}/?.lua;{1}/?/init.lua;{current}",
                root.display(),
                shared.display()
            ),
        )
        .unwrap();
    let nefor = lua.create_table().unwrap();
    let json = lua.create_table().unwrap();
    let array_metatable = lua.array_metatable();
    json.set(
        "mark_array",
        lua.create_function(move |_, table: Table| {
            table.set_metatable(Some(array_metatable.clone()));
            Ok(table)
        })
        .unwrap(),
    )
    .unwrap();
    let array_metatable = lua.array_metatable();
    json.set(
        "is_array",
        lua.create_function(move |_, table: Table| {
            Ok(table
                .metatable()
                .is_some_and(|value| value.to_pointer() == array_metatable.to_pointer()))
        })
        .unwrap(),
    )
    .unwrap();
    nefor.set("json", json).unwrap();
    lua.globals().set("nefor", nefor).unwrap();
    lua
}

#[test]
fn dynamic_each_requires_an_ordered_complete_stream() {
    harness()
        .load(
            r#"
            local factory = require("factories.dynamic-each")
            assert(factory.declaration.semantic.input.name == "nefor.dynamic.DynamicList")
            local emitted = {}
            local actor = assert(factory.construct("input", {},
              function(message) emitted[#emitted + 1] = message end))

            assert(actor.deliver({ messages = {{ arrival = { collection_seq = 1 }, message = {
              value = "a", dynamic = { kind = "item", collection = "c", index = 0 }
            }}}}) == nil)
            assert(actor.deliver({ messages = {{ arrival = { collection_seq = 1 }, message = {
              value = "b", dynamic = { kind = "item", collection = "c", index = 1 }
            }}}}) == nil)
            local done = actor.deliver({ messages = {{ arrival = { collection_seq = 1 }, message = {
              dynamic = { kind = "complete", collection = "c", count = 2 }
            }}}})

            assert(done.status == "ok")
            assert(#emitted == 4) -- ready, two indexed items, completion count
            assert(emitted[2].value.collection == "c" and emitted[2].value.index == 0)
            assert(emitted[2].value.value == "a")
            assert(emitted[3].value.index == 1 and emitted[3].value.value == "b")
            assert(emitted[4].kind == "nefor.dynamic.Complete")
            assert(emitted[4].value.count == 2)

            local bad = assert(factory.construct("bad", {}, function() end))
            local failure = bad.deliver({ messages = {{ arrival = { collection_seq = 1 }, message = {
              value = "late", dynamic = { kind = "item", collection = "x", index = 1 }
            }}}})
            assert(failure.status == "failed")
            assert(failure.value.kind == "dynamic_each_noncontiguous_item")
            "#,
        )
        .exec()
        .unwrap();
}

#[test]
fn dynamic_output_restores_source_order_and_supports_empty_collections() {
    harness()
        .load(
            r#"
            local factory = require("factories.dynamic-output")
            assert(factory.declaration.semantic.output.name == "nefor.dynamic.DynamicList")
            local emitted = {}
            local actor = assert(factory.construct("output", {},
              function(message) emitted[#emitted + 1] = message end,
              { next_collection_seq = function() return 2 end }))

            actor.deliver({ messages = {{ arrival = { collection_seq = 1 }, message = {
              value = { constructor = "Item", value = {
                collection = "c", index = 1, value = "second"
              }},
              semantic_value = { constructor = "Item", value = {
                collection = "c", index = 1, value = "semantic-second"
              }},
            }}}})
            actor.deliver({ messages = {{ arrival = { collection_seq = 1 }, message = { value = { constructor = "Complete", value = {
              collection = "c", count = 2
            }}}}}})
            local done = actor.deliver({ messages = {{ arrival = { collection_seq = 1 }, message = { value = { constructor = "Item", value = {
              collection = "c", index = 0, value = "first"
            }}}}}})

            assert(done.status == "ok")
            assert(#emitted == 4) -- ready, two ordered items, completion
            assert(emitted[2].value == "first" and emitted[2].dynamic.index == 0)
            assert(emitted[3].value == "second" and emitted[3].dynamic.index == 1)
            assert(emitted[3].semantic_value == "semantic-second")
            assert(emitted[4].dynamic.kind == "complete" and emitted[4].dynamic.count == 2)

            local bounded = assert(factory.construct("bounded", {}, function() end))
            assert(bounded.deliver({ messages = {{ arrival = { collection_seq = 1 }, message = {
              value = { constructor = "Complete", value = {
                collection = "bounded", count = 1
              }}
            }}}}) == nil)
            local out_of_range = bounded.deliver({ messages = {{ arrival = { collection_seq = 1 }, message = {
              value = { constructor = "Item", value = {
                collection = "bounded", index = 1, value = "late"
              }}
            }}}})
            assert(out_of_range.status == "failed")
            assert(out_of_range.value.kind == "dynamic_output_invalid_item")

            local false_complete = assert(factory.construct("false-complete", {}, function() end))
            local false_complete_failure = false_complete.deliver({ messages = {{ arrival = { collection_seq = 1 }, message = {
              value = { constructor = "Complete", value = {
                collection = "false-complete", index = 0, value = "wrong"
              }}
            }}}})
            assert(false_complete_failure.status == "failed")
            assert(false_complete_failure.value.kind == "dynamic_output_invalid_count")

            local false_item = assert(factory.construct("false-item", {}, function() end))
            local false_item_failure = false_item.deliver({ messages = {{ arrival = { collection_seq = 1 }, message = {
              value = { constructor = "Item", value = {
                collection = "false-item", count = 0
              }}
            }}}})
            assert(false_item_failure.status == "failed")
            assert(false_item_failure.value.kind == "dynamic_output_invalid_item")

            local empty_out = {}
            local empty = assert(factory.construct("empty", {},
              function(message) empty_out[#empty_out + 1] = message end,
              { next_collection_seq = function() return 2 end }))
            local empty_done = empty.deliver({ messages = {{ arrival = { collection_seq = 1 }, message = { value = { constructor = "Complete", value = {
              collection = "none", count = 0
            }}}}}})
            assert(empty_done.status == "ok")
            assert(#empty_out == 2)
            assert(empty_out[2].dynamic.kind == "complete" and empty_out[2].dynamic.count == 0)
            "#,
        )
        .exec()
        .unwrap();
}

#[test]
fn dynamic_index_preserves_occurrence_identity() {
    harness()
        .load(
            r#"
            local factory = require("factories.dynamic-index")
            assert(factory.construct("bad", { collection = "c", index = -1 }, function() end) == nil)
            local emitted = {}
            local actor = assert(factory.construct("index", { collection = "c", index = 4 },
              function(message) emitted[#emitted + 1] = message end, { operation_collection_seq = 19 }))
            local done = actor.deliver({ messages = {{ arrival = { collection_seq = 1 }, message = {
              value = { answer = 42 }, semantic_value = { answer = "canonical" }
            }}}})
            assert(done.status == "ok")
            assert(emitted[2].collection_seq == 19)
            assert(emitted[2].value.constructor == "Item")
            assert(emitted[2].value.value.collection == "c" and emitted[2].value.value.index == 4)
            assert(emitted[2].value.value.value.answer == 42)
            assert(emitted[2].semantic_value.constructor == "Item")
            assert(emitted[2].semantic_value.value.value.answer == "canonical")

            "#,
        )
        .exec()
        .unwrap();
}

#[test]
fn dynamic_all_waits_for_completion_and_preserves_order() {
    harness()
        .load(
            r#"
            local factory = require("factories.dynamic-all")
            assert(factory.declaration.semantic.input.name == "nefor.dynamic.DynamicList")
            assert(factory.construct("bad", {}, function() end) == nil)
            local emitted = {}
            local actor = assert(factory.construct("context", {
              item_schema = { version = 2, root = { kind = "record", fields = {
                { name = "finding", schema = { kind = "string" } }
              }}},
            }, function(message) emitted[#emitted + 1] = message end))

            actor.deliver({ messages = {{ arrival = { collection_seq = 1 }, message = {
              value = { finding = "first" },
              dynamic = { kind = "item", collection = "c", index = 0 },
            }}}})
            actor.deliver({ messages = {{ arrival = { collection_seq = 1 }, message = {
              value = { finding = "second" },
              dynamic = { kind = "item", collection = "c", index = 1 },
            }}}})
            assert(#emitted == 1) -- ready only: no partial provider turn
            local done = actor.deliver({ messages = {{ arrival = { collection_seq = 1 }, message = {
              dynamic = { kind = "complete", collection = "c", count = 2 },
            }}}})
            assert(done.status == "ok")
            assert(#emitted == 2)
            local turn = emitted[2]
            assert(turn.kind == "generic-provider.ProviderOut")
            assert(turn.value.content.value[1].finding == "first")
            assert(turn.value.content.value[2].finding == "second")
            assert(turn.value.content.mag_type.root.kind == "list")
            assert(turn.messages[1].content == turn.value.content)

            local empty_out = {}
            local empty = assert(factory.construct("empty", {
              item_schema = { version = 2, root = { kind = "string" } },
            }, function(message) empty_out[#empty_out + 1] = message end))
            local empty_done = empty.deliver({ messages = {{ arrival = { collection_seq = 1 }, message = {
              dynamic = { kind = "complete", collection = "empty", count = 0 },
            }}}})
            assert(empty_done.status == "ok")
            assert(#empty_out[2].value.content.value == 0)
            assert(nefor.json.is_array(empty_out[2].value.content.value))
            "#,
        )
        .exec()
        .unwrap();
}

#[test]
fn dynamic_output_overlaps_collections_and_numbers_them_ready_first() {
    harness()
        .load(
            r#"
            local output = require("factories.dynamic-output")
            local emitted, next_sequence = {}, 20
            local actor = assert(output.construct("traverse", {}, function(message)
              emitted[#emitted + 1] = message
            end, { next_collection_seq = function()
              next_sequence = next_sequence + 1
              return next_sequence
            end }))
            local function deliver(sequence, tag, value)
              return actor.deliver({ messages = {{
                arrival = { collection_seq = sequence },
                message = { value = { constructor = tag, value = value } },
              }}})
            end
            assert(deliver(5, "Complete", { collection = "slow", count = 2 }) == nil)
            assert(deliver(5, "Item", { collection = "slow", index = 1, value = "second" }) == nil)
            assert(next_sequence == 20) -- Do not reserve an output sequence for pending work.
            assert(deliver(8, "Complete", { collection = "empty", count = 0 }).status == "ok")
            assert(deliver(5, "Item", { collection = "slow", index = 0, value = "first" }).status == "ok")
            assert(#emitted == 5)
            assert(emitted[2].dynamic.collection == "empty" and emitted[2].dynamic.count == 0)
            assert(emitted[2].collection_seq == 21)
            assert(emitted[3].value == "first" and emitted[4].value == "second")
            for i = 3, 5 do
              assert(emitted[i].collection_seq == 22 and emitted[i].dynamic.collection == "slow")
            end
            assert(emitted[5].dynamic.kind == "complete" and emitted[5].dynamic.count == 2)
            assert(deliver(9, "Complete", { collection = "fresh", count = 0 }).status == "ok")
            assert(deliver(8, "Complete", { collection = "empty", count = 0 }).status == "failed")
            assert(#emitted == 6)
            "#,
        )
        .exec()
        .unwrap();
}

/// Empty collections arrive as completion markers alone, numbered by their
/// sequence; the structural nodes keep no closed collection and fail a stale
/// marker. The runtime's half (`run/tests.rs`,
/// `empty_dynamic_collections_advance_the_stream_and_stale_sequences_fail`)
/// refuses the stale marker before it is routed.
#[test]
fn dynamic_empty_streams_reject_stale_sequences_without_retaining_closed_collections() {
    harness()
        .load(
            r#"
            local function discard() end
            local each = require("factories.dynamic-each").construct("each", {}, discard)
            local all = require("factories.dynamic-all").construct("all", {
              item_schema = { root = { kind = "string" } },
            }, discard)
            local emitted = 0
            local output = require("factories.dynamic-output").construct("output", {}, discard, {
              next_collection_seq = function() emitted = emitted + 1; return emitted end,
            })
            -- What routing hands a node for an empty collection's marker.
            local function marker(seq)
              local dynamic = { kind = "complete", collection = "empty-" .. seq, count = 0 }
              return { collection_seq = seq, payload = { kind = "Out", dynamic = dynamic } }
            end
            local function delivery(fields, message)
              return { messages = {{ arrival = fields, message = message or fields.payload }} }
            end
            local function complete(fields)
              return { value = { constructor = "Complete",
                value = { collection = fields.payload.dynamic.collection, count = 0 } } }
            end
            local function collect(seq)
              local fields = marker(seq)
              assert(each.deliver(delivery(fields)).status == "ok")
              assert(all.deliver(delivery(fields)).status == "ok")
              assert(output.deliver(delivery(fields, complete(fields))).status == "ok")
            end
            for seq = 1, 64 do collect(seq) end
            collectgarbage("collect")
            local baseline = collectgarbage("count")
            for seq = 65, 8192 do collect(seq) end
            collectgarbage("collect")
            assert(collectgarbage("count") - baseline < 64, "closed collections accumulated")
            assert(emitted == 8192)
            local stale = marker(17)
            assert(each.deliver(delivery(stale)).status == "failed")
            assert(all.deliver(delivery(stale)).status == "failed")
            assert(output.deliver(delivery(stale, complete(stale))).status == "failed")
            assert(emitted == 8192)
            "#,
        )
        .exec()
        .unwrap();
}
