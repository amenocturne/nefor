return function(runtime_root)
  local envelope = require("core.envelope")
  local decode = require("core.json_decode").owned
  local replay = require("core.replay_window")
  local protocol = require("nefor.conversation_protocol")
  local call_pattern = "^fixture%-canonical%-tool([1-4])$"
  local tui = { now_ms = function() return 0 end }
  _G.tui = tui
  package.preload["nefor-tui"] = function()
    return { util = dofile(runtime_root .. "/plugins/nefor-tui/lua/util.lua") }
  end
  local inspector = require("libs.chat.inspector_results")
  local refs, state = {}, nil

  -- The observer records the live bus independently of the session recorder.
  local function record(entry)
    local file = assert(io.open("inspector-lookups.jsonl", "ab"))
    assert(file:write(entry.payload, "\n"))
    assert(file:close())
  end

  nefor.bus.on_event(protocol.tool_result_request.kind, function(entry)
    local env = decode(entry.payload)
    if env.from == "fixture-inspector" and not replay.active() then record(entry) end
  end)

  nefor.bus.on_event(protocol.projection_delta.kind, function(entry)
    local env = decode(entry.payload)
    local body = env.body
    if state or replay.active() or body.replay or env.from ~= "conversation-manager" then return end
    for _, id in ipairs(body.change.tool_result_ready_ids or {}) do
      local slot = tonumber(id:match(call_pattern))
      if slot then refs[slot] = { index = slot, tool_call_id = id, conversation_id = body.conversation_id } end
    end
    for i = 1, 4 do if not refs[i] then return end end

    -- Only the inspector's view state is synthesized. Lookup effects and the
    -- reply consumer below are the same reducer used by the live popup.
    local effects = {}
    state = inspector.reconcile({}, {
      inspector_result_timeout_ms = 137,
      popup = { variant = "node_inspector", run_id = "fixture", actor_id = "executor" },
      node_previews = { fixture = { executor = {
        outputs = { handle = true }, output_facts = { handle = { arrival_id = "handle" } },
      } } },
      mag_firings = { fixture = { firing = { { arrival_id = "calls" } } } },
      mag_arrivals = { fixture = {
        calls = { control_metadata = { tool_result_refs = refs } },
        handle = { wire = "generic-tool.ToolHandle", from = "executor",
          value = { results = { {}, {}, {}, {} } }, control_metadata = { firing_id = "firing" } },
      } },
    }, effects, {})
    for _, effect in ipairs(effects) do
      if effect.kind == "send_to" then
        assert(effect.target == "engine" and effect.body.kind == protocol.tool_result_request.kind)
        -- "engine" is the TUI's upstream target, not a plugin name.
        -- The Lua-origin equivalent publishes to the bus for the manager actor.
        envelope.emit_as("fixture-inspector", nil, effect.body)
      end
    end
  end)

  nefor.bus.on_event(protocol.tool_result_reply.kind, function(entry)
    local env = decode(entry.payload)
    if not state or replay.active() or env.from ~= "conversation-manager" then return end
    local body = env.body
    if not body.tool_call_id:match(call_pattern) then return end
    for key, row in pairs(state.popup.tool_results) do
      if row.request and row.request.request_id == body.request_id then
        state = inspector.reply(body, state)
        local result = state.popup.tool_results[key]
        assert(result.status == "ready", result.code or "inspector did not settle the lookup")
        assert(result.text == body.text)
        record(entry)
        return
      end
    end
    -- Keep an unexpected or duplicate live reply visible to the Rust oracle.
    record(entry)
  end)
end
