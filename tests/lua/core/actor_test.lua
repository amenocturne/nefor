-- lua/core/actor_test.lua — unit tests for the generic
-- identity-passthrough actor spec helper in core.actor.
--
-- Loaded by `crates/nefor/tests/core_actor_test.rs` against a mock
-- `nefor.engine` surface that records send/deliver calls into a shared
-- `_test.calls()` buffer.

local json = nefor.json
local actor = require("core.actor")
local event = require("core.event")

local function assert_eq(actual, expected, msg)
  if actual ~= expected then
    error(string.format(
      "assertion failed: %s\n  expected: %s\n  actual:   %s",
      msg or "values differ",
      tostring(expected),
      tostring(actual)), 2)
  end
end

local function assert_true(cond, msg)
  if not cond then
    error("assertion failed: " .. (msg or "condition was false"), 2)
  end
end

-- A resume opening or completion can be the only envelope in a callback.
do
  local session = require("nefor.session_protocol")
  local to_plugin = require("libs.compositors.chat_bridge").spawn_spec({ "mock-tui" }).to_plugin
  local function event(body, replay)
    return { type = "event", from = "sessions", body = body, replay = replay or false }
  end
  local opening = event(session.session_start { session_id = "s", from_resume = true, resume_id = "r" })
  local completion = event(session.resume_ended { session_id = "s", resume_id = "r" })
  local failure = event(session.transition_failed { operation = "resume", resume_id = "r", message = "read failed" })
  local normal = event(session.session_start { session_id = "new" })
  local batches = {}
  nefor.engine.deliver_batch = function(peer, payloads)
    assert_eq(peer, "nefor-tui")
    batches[#batches + 1] = payloads
  end

  to_plugin({ opening })
  to_plugin({ completion })
  to_plugin({ failure })
  assert_eq(#batches, 3, "standalone controls each use protected delivery")
  for index, expected in ipairs({ opening, completion, failure }) do
    assert_eq(#batches[index], 1)
    local wire = json.decode(batches[index][1])
    assert_eq(wire.body.kind, expected.body.kind)
    assert_eq(wire.body.resume_id, "r")
    assert_eq(wire.replay, nil, "no framework provenance on the wire")
    assert_eq(expected.replay, false, "protection does not mark the live envelope as replay")
  end
  assert_eq(#_test.calls(), 0, "protected controls do not also use normal delivery")

  local history = event({ kind = "conversation.fact.recorded" }, true)
  local frame_end = event(session.replay_end { session_id = "s" })
  to_plugin({ history, frame_end, failure })
  assert_eq(#batches, 4)
  assert_eq(#batches[4], 3)
  for index, expected in ipairs({ history, frame_end, failure }) do
    assert_eq(json.decode(batches[4][index]).body.kind, expected.body.kind, "batch keeps dispatch order")
  end

  local unrelated = event({ kind = "test.live", resume_id = "r" })
  local no_id = event(session.transition_failed { operation = "resume", session_id = "s", message = "read failed" })
  to_plugin({ normal, unrelated, no_id })
  assert_eq(#batches, 4, "non-resume live traffic does not use protected delivery")
  local deliveries = _test.calls()
  assert_eq(#deliveries, 3)
  for index, expected in ipairs({ normal, unrelated, no_id }) do
    assert_eq(deliveries[index].target, "nefor-tui")
    assert_eq(json.decode(deliveries[index].payload).body.kind, expected.body.kind)
  end
  _test.calls_clear()
  nefor.engine.deliver_batch = nil
end

-- ----------------------------------------------------------------
-- identity_spec preserves name and command
-- ----------------------------------------------------------------
do
  local spec = actor.identity_spec("some-plugin", { "/path/to/bin", "--flag" })
  assert_eq(spec.name, "some-plugin", "spec.name")
  assert_eq(spec.command[1], "/path/to/bin", "spec.command[1]")
  assert_eq(spec.command[2], "--flag", "spec.command[2]")
  assert_eq(type(spec.from_plugin), "function", "from_plugin is fn")
  assert_eq(type(spec.to_plugin), "function", "to_plugin is fn")
  assert_eq(type(spec.receive_msg), "function", "receive_msg is fn")
end

-- ----------------------------------------------------------------
-- event.decode accepts only event-shaped payloads with table body+kind
-- ----------------------------------------------------------------
do
  local evt, err = event.decode({
    payload = json.encode({ type = "event", body = { kind = "tool.result", id = "x" } }),
  })
  assert_true(evt ~= nil, "valid event decodes: " .. tostring(err))
  assert_eq(evt.kind, "tool.result", "decoded kind")
  assert_eq(evt.body.id, "x", "decoded body preserved")
end

do
  local evt = event.decode({
    payload = json.encode({ type = "event", body = "not a body" }),
  })
  assert_eq(evt, nil, "non-table body rejected")
end

do
  local evt = event.decode({
    payload = json.encode({ type = "event", body = { id = "missing kind" } }),
  })
  assert_eq(evt, nil, "missing body.kind rejected")
end

-- ----------------------------------------------------------------
-- from_plugin publishes every envelope verbatim (broadcast)
-- ----------------------------------------------------------------
do
  _test.calls_clear()
  local spec = actor.identity_spec("p", { "x" })
  spec.from_plugin({
    { type = "event", from = "p", body = { kind = "k1" } },
    { type = "event", from = "p", body = { kind = "k2" } },
  })
  local calls = _test.calls()
  assert_eq(#calls, 2, "publishes one envelope per input")
  for _, c in ipairs(calls) do
    assert_eq(c.target, nil, "broadcast (target nil)")
    local env = json.decode(c.payload)
    assert_eq(env.type, "event", "type preserved")
    assert_eq(env.from, "p", "from preserved")
  end
end

-- ----------------------------------------------------------------
-- from_plugin defaults env.from to spec name when missing
-- ----------------------------------------------------------------
do
  _test.calls_clear()
  local spec = actor.identity_spec("p", { "x" })
  spec.from_plugin({
    { type = "event", body = { kind = "k" } }, -- no `from`
  })
  local calls = _test.calls()
  assert_eq(#calls, 1, "one publish")
  local env = json.decode(calls[1].payload)
  assert_eq(env.from, "p", "from defaults to spec name when missing")
end

-- ----------------------------------------------------------------
-- from_plugin skips envelopes with non-table body
-- ----------------------------------------------------------------
do
  _test.calls_clear()
  local spec = actor.identity_spec("p", { "x" })
  spec.from_plugin({
    { type = "event", from = "p", body = nil },
    { type = "event", from = "p", body = "not a table" },
  })
  assert_eq(#_test.calls(), 0, "non-table bodies are skipped")
end

-- ----------------------------------------------------------------
-- to_plugin: skips env.replay
-- ----------------------------------------------------------------
do
  _test.calls_clear()
  local spec = actor.identity_spec("p", { "x" })
  spec.to_plugin({
    { type = "event", from = "other", ts = "t1", replay = true,
      body = { kind = "anything" } },
  })
  assert_eq(#_test.calls(), 0, "replay envelopes are skipped")
end

-- ----------------------------------------------------------------
-- to_plugin: skips self-emissions
-- ----------------------------------------------------------------
do
  _test.calls_clear()
  local spec = actor.identity_spec("p", { "x" })
  spec.to_plugin({
    { type = "event", from = "p", ts = "t1", body = { kind = "echo" } },
  })
  assert_eq(#_test.calls(), 0, "self-emissions are skipped")
end

-- ----------------------------------------------------------------
-- to_plugin: delivers normal envelopes, strips framework-only fields
-- ----------------------------------------------------------------
do
  _test.calls_clear()
  local spec = actor.identity_spec("p", { "x" })
  spec.to_plugin({
    { type = "event", from = "peer", ts = "t1",
      body = { kind = "tool.invoke" } },
  })
  local calls = _test.calls()
  assert_eq(#calls, 1, "one delivery")
  assert_eq(calls[1].target, "p", "delivered to p")
  local env = json.decode(calls[1].payload)
  assert_eq(env.from, "peer", "from preserved")
  assert_eq(env.replay, nil, "replay field stripped (would not exist anyway)")
  assert_eq(env.body.kind, "tool.invoke", "body preserved")
end

-- ----------------------------------------------------------------
-- argument validation
-- ----------------------------------------------------------------
do
  local ok = pcall(actor.identity_spec, nil, { "x" })
  assert_true(not ok, "rejects nil name")

  ok = pcall(actor.identity_spec, "", { "x" })
  assert_true(not ok, "rejects empty name")

  ok = pcall(actor.identity_spec, "p", nil)
  assert_true(not ok, "rejects nil command")

  ok = pcall(actor.identity_spec, "p", "not a table")
  assert_true(not ok, "rejects non-table command")
end

-- The report crosses the ordinary bus and chat bridge, even when the actor
-- that threw cannot handle the report itself.
do
  _test.calls_clear()
  local record_send = nefor.engine.send
  nefor.engine.try_send = function(payload, target)
    record_send(payload, target)
    return true
  end
  nefor.engine.send = function() error("actor reports must use try_send", 0) end
  local listeners = {}
  nefor.bus = { on_event = function(_, callback) listeners[#listeners + 1] = callback end }
  local function dispatch(entry)
    for _, callback in ipairs(listeners) do callback(entry) end
  end
  local logs = {}
  nefor.log.error = function(summary, fields)
    logs[#logs + 1] = { summary = summary, actor = fields.actor, error = fields.error }
  end
  actor.install()
  local reason = "synthetic handler failure"
  actor.spawn { name = "throwing", receive_msg = function() error(reason, 0) end }
  local received = {}
  actor.spawn { name = "observer", receive_msg = function(entry)
    received[#received + 1] = assert(event.decode(entry)).kind
  end }
  local function dispatch_body(body)
    dispatch { payload = json.encode({ type = "event", from = "engine", body = body }) }
  end
  local function dispatch_kind(kind) dispatch_body { kind = kind } end

  dispatch_kind("test.input")
  assert_eq(received[1], "test.input", "sibling receives the original input")
  assert_eq(logs[1].summary, "actor: receive_msg raised")
  assert_eq(logs[1].actor, "throwing")
  assert_eq(logs[1].error, reason)
  local sent = _test.calls()
  assert_eq(#sent, 1, "one report")
  assert_eq(sent[1].target, nil, "frontend-neutral broadcast")
  local report = json.decode(sent[1].payload)
  assert_eq(report.from, "engine")
  assert_eq(report.body.kind, "actor.handler_failed")
  assert_eq(report.body.actor, "throwing")
  assert_eq(report.body.message, reason)
  assert_eq(report.type, "event")
  assert_eq(report.ts, nefor.engine.now())
  dispatch(sent[1])
  local report_correlation = { kind = "actor.handler_failed" }
  local function failed_delivery(count, correlations)
    dispatch_body { kind = "ncp.delivery_failed", count = count, correlations = correlations }
  end
  failed_delivery(1, { report_correlation })
  assert_eq(#_test.calls(), 1, "no recursive reports")
  assert_eq(#logs, 3, "exceptions on diagnostics are still logged")
  assert_eq(received[2], "actor.handler_failed")
  assert_eq(received[3], "ncp.delivery_failed")

  local function identity(value) return value end
  package.preload["nefor-tui"] = function()
    return { widget = {}, bordered_box = identity, util = {
      NIL = {}, shallow_merge = function(base, patch)
        local result = {}
        for k, v in pairs(base) do result[k] = v end
        for k, v in pairs(patch) do result[k] = v end
        return result
      end,
    } }
  end
  tui = { text = identity, column = identity }
  require("libs.compositors.chat_bridge").spawn_spec({ "mock-tui" }).to_plugin({ report })
  local delivery = _test.calls()[2]
  assert_eq(delivery.target, "nefor-tui")
  local body = json.decode(delivery.payload).body
  local handlers = require("libs.chat.controller").default_handlers()
  local state, effects = handlers[body.kind](body, { entries = {}, pending = true, turn_started_at = 42 })
  assert_true(state.pending and state.turn_started_at == 42, "report does not settle a turn")
  assert_eq(#effects, 0)
  local widget = require("libs.chat.entries").render(state.entries[1])
  assert_eq(widget.children[1].content, "✗ Lua actor failed: throwing")
  assert_eq(widget.children[2].content, "  " .. reason)

  reason = string.rep("x", 2047) .. "é"
  dispatch_kind("test.input")
  local clipped = json.decode(_test.calls()[3].payload).body.message
  assert_eq(clipped, string.rep("x", 2047) .. "… (see engine log)")
  assert_eq(logs[4].error, reason, "log retains unclipped error")

  reason = "bad byte: " .. string.char(255)
  dispatch_kind("test.input")
  assert_eq(json.decode(_test.calls()[4].payload).body.message, "bad byte: … (see engine log)")
  assert_eq(logs[5].error, reason)

  failed_delivery(2, { report_correlation, report_correlation })
  assert_eq(#_test.calls(), 4, "a complete batch of reports is log-only")
  local unrelated = { kind = "tool.invoke" }
  for _, case in ipairs({
    { count = 1, correlations = { unrelated }, label = "unrelated" },
    { count = 2, correlations = { report_correlation, unrelated }, label = "mixed" },
    { count = 17, correlations = { report_correlation }, label = "incomplete" },
    { label = "uncorrelated" },
  }) do
    reason = case.label
    local before = #_test.calls()
    failed_delivery(case.count, case.correlations)
    local calls = _test.calls()
    assert_eq(#calls, before + 1, case.label .. " delivery failure still reports actor errors")
    local body = json.decode(calls[#calls].payload).body
    assert_eq(body.kind, "actor.handler_failed")
    assert_eq(body.message, case.label)
  end

  nefor.engine.try_send = function()
    return nil, { code = "frame_too_large", message = "report admission rejected" }
  end
  local before = #_test.calls()
  dispatch_kind("test.later_input")
  assert_eq(#_test.calls(), before, "admission rejection does not publish")
  assert_eq(received[#received], "test.later_input", "report rejection does not stop dispatch")
  assert_eq(logs[#logs].summary, "actor: handler failure report could not be published")
  assert_eq(logs[#logs].error, "report admission rejected")
end
