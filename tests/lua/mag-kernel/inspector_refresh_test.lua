local path = assert(package.searchpath("kinds", package.path)):match("^(.*)/") .. "/../../../../tests/lua/mag-kernel"
local popup = dofile(path .. "/inspector_popup_fixture.lua")
local protocol = require("nefor.conversation_protocol")
local runtime = require("libs.conversation-manager.runtime")
local json = nefor.json

local function fixture(with_sibling)
  local dispatch, text_present, state = popup()
  local run, actor, conv, call = "run", "executor", "conversation", "shared-call"
  local requests, replies = {}, {}
  local bus
  local function update(kind, body)
    for _, effect in ipairs(dispatch(kind, body)) do
      local request = effect.body
      if request and request.kind == protocol.tool_result_request.kind then
        assert(effect.target == "engine" and request.conversation_id == conv and request.tool_call_id == call)
        for key in pairs(request) do
          assert(key == "kind" or key == "request_id" or key == "conversation_id" or key == "tool_call_id", key)
        end
        requests[#requests + 1] = request
        if bus then bus[#bus + 1] = request end
      end
    end
  end
  -- Use real canonical admission, deltas and lookup replies; only the bus and
  -- widget host are fixtures. Do not select the MAG conversation as lead chat.
  local manager = runtime.build {
    inspector_transport = {
      take_request = function(_, env) return env.body.request, "test-opening" end,
      publish_reply = function(reply) if bus then bus[#bus + 1] = reply else replies[#replies + 1] = reply end end,
    },
    service = require("libs.conversation-manager.service").new(),
    now = function() return "t" end,    emit = function(payload)
      local body = json.decode(payload).body
      assert(body.kind ~= protocol.fact_rejected.kind, payload)
      if bus then
        bus[#bus + 1] = body
      elseif body.kind == protocol.projection_delta.kind then
        update(body.kind, body)
      elseif body.kind == protocol.tool_result_reply.kind then
        replies[#replies + 1] = body
      end
    end,
  }
  local function send(body)
    if body.kind == protocol.tool_result_request.kind then
      body = protocol.inspector_request_pending { request = body }
    end
    manager.receive_msg { origin = "fixture", payload = json.encode({ from = "fixture", body = body }) }
  end
  local serial = 0
  local function fact(kind, event, conversation)
    serial = serial + 1
    event.kind, event.event_id, event.conversation_id = kind, "fact:" .. serial, conversation or conv
    local body = protocol.fact_append { fact = event }
    if bus then bus[#bus + 1] = body else send(body) end
  end
  local function ordered(produce)
    -- Manager publications and UI requests go to the tail, never re-enter
    -- an actor inline. In particular deltas precede replies to later reads.
    bus = {}
    produce()
    local i = 1
    while i <= #bus do
      local body = bus[i]
      if body.kind == protocol.fact_append.kind or body.kind == protocol.tool_result_request.kind then
        send(body)
      elseif body.kind == protocol.projection_delta.kind or body.kind == protocol.tool_result_reply.kind then
        update(body.kind, body)
      end
      i = i + 1
    end
    bus = nil
  end
  local function lookup(request, expected_error)
    send(request)
    local reply = assert(table.remove(replies, 1))
    assert(reply.request_id == request.request_id)
    assert((reply.error and reply.error.code) == expected_error)
    return reply
  end
  local function batch(n)
    local firing, arrival, cap = "firing:" .. n, "calls:" .. n, "cap:" .. n
    update("mag.arrival", { run_id = run, from = "producer", arrival_id = arrival,
      wire = "generic-tool.ToolCalls", value = {}, control_metadata = { tool_result_refs = {
        { conversation_id = conv, tool_call_id = call, index = 1 },
      } } })
    update("mag.firing", { run_id = run, id = actor, firing_id = firing, arrivals = { { arrival_id = arrival } } })
    update("tool-gate.tool.invoke", { id = cap, name = "fixture", args = {}, invocation = {
      capability_id = cap, run_id = run, actor_id = actor, tool_slot = { firing_id = firing, index = 1 },
    } })
    update("tool.result", { id = cap, result = "raw-transport:" .. n })
  end
  local function open()
    local panel = require("libs.chat.run_panel")
    for i, row in ipairs(panel.row_model(state(), 0)) do
      if row.kind == "logical_node" and row.logical_node.members[1].id == actor then
        state().sidebar_cursor = i
        update("key.space")
        assert(state().popup and state().popup.actor_ids[1] == actor)
        return
      end
    end
    error("executor not visible")
  end
  update("mag.run_started", { run_id = run, run_name = run, principal = "lead" })
  update("mag.actor_spawned", { run_id = run, id = actor, factory = "run-tool" })
  fact("created", { provenance = { provider = "offline", model = "mock", surface = "lead" } })
  fact("message_started", { message_id = "assistant", role = "assistant" })
  fact("tool_exchange_started", { exchange_id = "exchange", message_id = "assistant", tool_call_id = call })
  fact("tool_call_completed", { exchange_id = "exchange", call = { id = call, name = "fixture", arguments = {} } })
  if with_sibling then
    fact("tool_exchange_started", { exchange_id = "sibling-exchange", message_id = "assistant" })
    fact("tool_call_completed", { exchange_id = "sibling-exchange",
      call = { id = "sibling", name = "fixture", arguments = {} } })
  end
  fact("message_completed", { message_id = "assistant" })
  fact("message_started", { message_id = "result", role = "tool", tool_call_id = call })
  return { update = update, open = open, batch = batch, fact = fact, lookup = lookup, requests = requests,
    ordered = ordered, has = text_present, conv = conv, call = call }
end

local function settle(f)
  f.fact("tool_result_recorded", { exchange_id = "exchange", result = "canonical text" })
  f.fact("message_completed", { message_id = "result" })
end

local function reused_call()
  local f = fixture()
  settle(f)
  f.batch(1)
  f.open()
  local first = f.lookup(assert(f.requests[1]))
  f.update(first.kind, first)
  assert(f.has("canonical text", true))
  f.fact("message_started", { message_id = "next", role = "assistant" })
  assert(#f.requests == 1, "unrelated assistant start should not recheck a ready row")
  f.fact("tool_exchange_started", { exchange_id = "next-exchange", message_id = "next", tool_call_id = f.call })
  f.lookup(protocol.tool_result_request { request_id = "fresh", conversation_id = f.conv, tool_call_id = f.call },
    "tool_result_ambiguous")
  assert(not f.has("canonical text", true), "open popup kept ready text after canonical lookup became ambiguous")
  local ambiguous = f.lookup(assert(f.requests[2]), "tool_result_ambiguous")
  f.batch(2)
  assert(#f.requests == 3, "later firing must have its own lookup")
  f.update(ambiguous.kind, ambiguous)
  assert(f.has("Loading model-facing tool result") and not f.has("tool_result_ambiguous"),
    "earlier firing reply settled the current firing")
  local current = f.lookup(f.requests[3], "tool_result_ambiguous")
  f.update(current.kind, current)
  assert(f.has("tool_result_ambiguous") and not f.has("canonical text", true) and not f.has("raw-transport:2"))
  f.ordered(function()
    f.fact("tool_exchange_started", { exchange_id = "unrelated-exchange", message_id = "next" })
    f.fact("tool_call_completed", { exchange_id = "unrelated-exchange",
      call = { id = "unrelated", name = "fixture", arguments = {} } })
  end)
  assert(#f.requests == 3 and f.has("tool_result_ambiguous"), "unrelated ID must not refresh an ambiguous row")
  f.ordered(function()
    f.fact("tool_call_completed", { exchange_id = "next-exchange",
      call = { id = "reassigned", name = "fixture", arguments = {} } })
  end)
  assert(#f.requests == 4 and f.has("canonical text", true), "reassigning the provisional ID resolves ambiguity")
end

local function unrelated_settlement()
  local f = fixture()
  f.batch(1)
  f.ordered(f.open)
  assert(f.has("tool_result_not_settled"))

  f.ordered(function()
    f.fact("created", { provenance = { provider = "offline", model = "mock", surface = "lead" } }, "other")
    f.fact("message_started", { message_id = "unrelated-assistant", role = "assistant" })
    f.fact("tool_exchange_started", { exchange_id = "unrelated-exchange", message_id = "unrelated-assistant" })
    f.fact("tool_call_completed", { exchange_id = "unrelated-exchange",
      call = { id = "unrelated", name = "fixture", arguments = {} } })
    f.fact("message_completed", { message_id = "unrelated-assistant" })
    f.fact("message_started", { message_id = "unrelated-result", role = "tool", tool_call_id = "unrelated" })
    f.fact("tool_result_recorded", { exchange_id = "unrelated-exchange", result = "unrelated text" })
    f.fact("message_completed", { message_id = "unrelated-result" })
  end)
  assert(#f.requests == 1 and f.has("tool_result_not_settled"), "unrelated calls must not refresh the row")
end

local function ordered_settlement(with_sibling)
  local f = fixture(with_sibling)
  f.batch(1)
  f.ordered(f.open)
  assert(f.has("tool_result_not_settled"))
  if with_sibling then
    f.ordered(function()
      f.fact("tool_result_recorded", { exchange_id = "exchange", result = "canonical text", allocation = "continuation" })
      f.fact("message_completed", { message_id = "result" })
    end)
    assert(#f.requests == 1 and f.has("tool_result_not_settled"), "original sibling is still unsettled")
    f.ordered(function()
      f.fact("message_started", { message_id = "sibling-result", role = "tool", tool_call_id = "sibling" })
      f.fact("tool_error_recorded", { exchange_id = "sibling-exchange", error = "failed", error_format = "verbatim",
        allocation = "continuation" })
      f.fact("message_completed", { message_id = "sibling-result" })
    end)
  else
    f.ordered(function()
      settle(f)
    end)
  end
  assert(f.has("canonical text", true) and #f.requests == 2, "ordered current reply must settle the single refresh")
end

local function in_flight_before_settlement()
  local f = fixture()
  f.batch(1)
  f.open()
  local stale = f.lookup(assert(f.requests[1]), "tool_result_not_settled")
  settle(f)
  assert(#f.requests == 1)
  f.update(stale.kind, stale)
  assert(#f.requests == 2 and f.has("Loading model-facing tool result"))
  local current = f.lookup(f.requests[2])
  f.update(current.kind, current)
  assert(f.has("canonical text", true) and #f.requests == 2)
end

local function final_unused_file()
  for _, case in ipairs({
    { file = path .. "/inspector_popup_fixture.lua", expected = "local function", reason = "feedback_rejected" },
    { file = path .. "/no-output.txt", expected = "Full tool output unavailable", reason = "feedback_without_waiting_turn" },
    { file = path, expected = "Full tool output unavailable", reason = "incomplete_batch_killed" },
    { expected = "no full-output file was retained", reason = "standalone_without_consumer" },
  }) do
    local f = fixture()
    f.batch(1)
    f.ordered(f.open)
    assert(f.has("tool_result_not_settled") and not f.has("raw-transport:1"))
    local function disposition(firing)
      f.update("mag.diagnostic", { run_id = "run", from = "executor", diagnostic = {
        kind = "unused_tool_results", firing_id = firing, reason = case.reason,
        slots = { { id = f.call, index = 1, status = "ok", path = case.file } },
      } })
    end
    disposition("unrelated")
    assert(f.has("tool_result_not_settled"))
    disposition("firing:1")
    assert(f.has(case.expected) and not f.has("raw-transport:1") and #f.requests == 1)
    -- Opening on replay after disposition reads the slot directly; it does not
    -- first wait for a canonical lookup to fail.
    local replay = fixture()
    replay.batch(1)
    replay.ordered(function()
      replay.update("mag.diagnostic", { run_id = "run", from = "executor", diagnostic = {
        kind = "unused_tool_results", firing_id = "firing:1", reason = case.reason,
        slots = { { id = replay.call, index = 2, status = "ok", path = path .. "/wrong-slot.txt" },
          { id = replay.call, index = 1, status = "ok", path = case.file } },
      } })
      replay.open()
    end)
    assert(replay.has(case.expected) and not replay.has("wrong-slot.txt"))
    assert(#replay.requests == 0 and not replay.has("raw-transport:1"))
  end
end

local failures = {}
for _, test in ipairs({
  reused_call, in_flight_before_settlement, unrelated_settlement, final_unused_file,
  function() ordered_settlement(false) end,
  function() ordered_settlement(true) end,
}) do
  local ok, err = pcall(test)
  if not ok then failures[#failures + 1] = err end
end
assert(#failures == 0, table.concat(failures, "\n"))
