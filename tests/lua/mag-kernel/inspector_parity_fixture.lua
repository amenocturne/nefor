return function(send, replies, run_id, conversation_id, calls_event, external, handle, prepared, requests)
  local path = assert(package.searchpath("kinds", package.path)):match("^(.*)/") .. "/../../../../tests/lua/mag-kernel"
  local dispatch, text_present, state, set_time = dofile(path .. "/inspector_popup_fixture.lua")()
  local function lookup_effects(effects)
    local lookups, timeouts = {}, {}
    for _, effect in ipairs(effects) do
      local body = effect.body or {}
      if body.kind == "conversation.tool_result.request" then
        assert(effect.target == "engine" and not lookups[body.tool_call_id])
        lookups[body.tool_call_id] = body
      elseif effect.kind == "dispatch_after" then
        assert(effect.delay_ms == 137)
        timeouts[body.tool_call_id] = body
      end
    end
    return lookups, timeouts
  end
  local function record_run(id, conv)
    dispatch("mag.run_started", { run_id = id, run_name = id, principal = "lead" })
    for _, actor in ipairs({ "worker.llm", "worker.run-tool", "worker.tool-result", "worker.inbox", "worker.answer-inbox" }) do
      dispatch("mag.actor_spawned", { run_id = id, id = actor, factory = actor:match("%.(.+)$") })
    end
    local refs = {}
    for i, ref in ipairs(calls_event.control_metadata.tool_result_refs) do
      assert(ref.conversation_id == conversation_id)
      refs[i] = { conversation_id = conv, index = ref.index, tool_call_id = ref.tool_call_id }
    end
    local function arrival(actor, id_suffix, wire, value, metadata)
      assert(next((lookup_effects(dispatch("mag.arrival", { run_id = id, from = actor, arrival_id = id_suffix,
        wire = wire, value = value, control_metadata = metadata })))) == nil)
    end
    local function firing(actor, firing_id, input)
      dispatch("mag.firing", { run_id = id, id = actor, firing_id = firing_id, arrivals = { { arrival_id = input } } })
    end
    local preview = require("frontend.chat.preview_state")
    local round = require("frontend.chat.run_panel").actor_spawned(state(),
      { run_id = id, id = "round", factory = "nefor.factory.provider-round" }, 0)
    local call = { id = external[1].id, name = external[1].name }
    round = preview.record_call(round, { kind = "tool_call_completed", run_id = id,
      actor_id = "round", conversation_id = conv, call = { tool_call_id = call.id, name = call.name } })
    round = preview.arrival(round, { run_id = id, from = "round", arrival_id = "round-out", wire = "round.Output",
      value = { value = { constructor = "ToolCalls", value = { calls = { call } } } } }, 1)
    round = preview.firing(round, { run_id = id, id = "worker.run-tool", firing_id = "round-tools",
      arrivals = { { arrival_id = "round-out" } } }, 2)
    local ref = preview.tool_result_ref(round, id, "round-tools", 1, "worker.run-tool")
    assert(ref.conversation_id == conv and ref.tool_call_id == call.id)
    arrival("worker.llm", "calls", "generic-tool.ToolCalls", calls_event, { tool_result_refs = refs })
    firing("worker.run-tool", "firing:1", "calls")
    for i, result in ipairs(handle.results) do
      local cap = id .. "/cap:" .. i
      dispatch("tool-gate.tool.invoke", { gate = "tool-gate", id = cap, name = result.name, args = {}, invocation = {
        capability_id = cap, run_id = id, actor_id = "worker.run-tool", tool_slot = { firing_id = "firing:1", index = i },
      } })
      dispatch("tool.stream", { id = cap, stream = "stdout", text = "raw-stream-sentinel" })
      dispatch("tool.result", { id = cap, result = external[i].output })
    end
    arrival("worker.run-tool", "handle", "generic-tool.ToolHandle", { value = handle }, { firing_id = "firing:1" })
    -- An inbox passes the results on by reference, alone or beside an outcome.
    local send_results = { constructor = "Send", value = { constructor = "Resume", value = { feedback = handle } } }
    arrival("worker.inbox", "dispatch", "nefor.nudges.Dispatch", { value = send_results })
    arrival("worker.answer-inbox", "decision", "nefor.nudges.Decision",
      { value = { { constructor = "Pending", value = {} }, send_results } })
    firing("worker.tool-result", "firing:2", "handle")
    arrival("worker.tool-result", "prepared", "generic-provider.ProviderOut", prepared,
      prepared.control_metadata)
    firing("worker.llm", "firing:3", "prepared")
  end
  record_run(run_id .. ":other", "other-conversation")
  record_run(run_id, conversation_id)
  local panel = require("frontend.chat.run_panel")
  local function open(id, actor)
    for i, row in ipairs(panel.row_model(state(), 0)) do
      if row.run_id == id and ((not actor and row.kind == "run_header")
          or (actor and row.kind == "logical_node" and row.logical_node.members[1].id == actor)) then
        state().sidebar_cursor = i
        local lookups, timeouts = lookup_effects(dispatch("key.space"))
        assert(state().popup.run_id == id)
        return lookups, timeouts
      end
    end
    error("inspector row missing: " .. id .. " / " .. tostring(actor))
  end
  local first = external[1].id
  local lookups, timeouts = open(run_id .. ":other")
  assert(lookups[first].conversation_id == "other-conversation")
  dispatch(timeouts[first].kind, timeouts[first])
  assert(text_present("lookup_timed_out"))
  dispatch("key.q")
  local previous = lookups[first]
  lookups = open(run_id, "worker.run-tool")
  assert(text_present("Loading model-facing tool result"))
  assert(not text_present(external[1].output) and not text_present("raw-stream-sentinel"))
  dispatch("conversation.tool_result.reply", {
    request_id = previous.request_id, conversation_id = conversation_id, tool_call_id = first, text = "stale",
    full_tool_output_unavailable = true })
  dispatch("conversation.tool_result.reply", {
    request_id = lookups[first].request_id, conversation_id = "other-conversation", tool_call_id = first, text = "wrong run" })
  assert(text_present("Loading model-facing tool result") and not text_present("stale") and not text_present("wrong run"))
  assert(not text_present("Full tool output unavailable"))
  local provider_text = {}
  for _, message in ipairs(requests) do
    if message.role == "tool" then provider_text[message.tool_call_id] = message.content end
  end
  local function settle(visible, unavailable)
    local count = 0
    for id, body in pairs(visible) do
      assert(body.conversation_id == conversation_id and provider_text[id])
      send(body)
      local reply = assert(table.remove(replies, 1))
      assert(reply.text == provider_text[id], "inspector lookup differed from serialized provider input")
      if unavailable and id == first then reply.full_tool_output_unavailable = true end
      assert(next((lookup_effects(dispatch(reply.kind, reply)))) == nil)
      assert(text_present(provider_text[id], true), "renderer did not receive exact provider text")
      count = count + 1
    end
    assert(count == #external, "one lookup per referenced slot, regardless of duplicate views")
  end
  settle(lookups, true)
  assert(text_present("Full tool output unavailable"))
  dispatch("key.q")
  local visible = open(run_id, "worker.tool-result")
  assert(not text_present(external[1].output) and not text_present(prepared.value.content[1].content, true))
  settle(visible)
  dispatch("key.q")
  for _, inbox in ipairs({ "worker.inbox", "worker.answer-inbox" }) do
    settle((open(run_id, inbox)))
    assert(not text_present("raw-stream-sentinel"))
    dispatch("key.q")
  end
  assert(not next((open(run_id, "worker.llm"))), "collapsed agent preview does not display the tool input")
  dispatch("key.q")
  lookups = open(run_id)
  dispatch("conversation.tool_result.reply", {
    request_id = lookups[first].request_id, conversation_id = conversation_id, tool_call_id = first,
    error = { code = "tool_result_not_settled" },
  })
  assert(text_present("tool_result_not_settled") and not text_present(external[1].output))
  local stale = lookups[first]
  dispatch("key.q")
  lookups = open(run_id)
  assert(lookups[first].request_id ~= stale.request_id)
  dispatch("conversation.tool_result.reply", {
    request_id = stale.request_id, conversation_id = conversation_id, tool_call_id = first, text = "closed-popup reply" })
  assert(not text_present("closed-popup reply"))
  settle(lookups)
  dispatch("key.q")
  -- Use the completed-run shortcut once the sidebar has no active rows.
  for id in pairs(state().runs) do
    dispatch("mag.run_complete", { run_id = id })
  end
  state().runs[run_id .. ":other"] = nil
  set_time(panel.LINGER_MS + 1)
  local collapsed = lookup_effects(dispatch("key.space"))
  assert(state().popup and state().popup.completed_archive and not next(collapsed))
  local detail = lookup_effects(dispatch("key.ctrl_o"))
  assert(not text_present(external[1].output) and not text_present(prepared.value.content[1].content, true))
  settle(detail)
  assert(not next((lookup_effects(dispatch("key.ctrl_o")))))
  assert(not text_present(provider_text[first], true))
  local reopened = lookup_effects(dispatch("key.ctrl_o"))
  assert(reopened[first].request_id ~= detail[first].request_id)
end
