-- lua/core/actor_test.lua — unit tests for core.actor: process line
-- ingress and handler failure reports.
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

-- A spawned process's stdout lines reach its actor's line handler as written.
do
  local spawned, batches, logged = {}, {}, {}
  local previous_plugins, previous_error = nefor.plugins, nefor.log.error
  nefor.plugins = { spawn = function(spec) spawned[#spawned + 1] = spec end }
  nefor.log.error = function(summary, fields) logged[#logged + 1] = { summary = summary, plugin = fields.plugin } end
  actor.spawn { name = "lines", command = { "/bin/cat" }, receive_msg = function() end,
    from_plugin_lines = function(lines) batches[#batches + 1] = lines end }
  actor.spawn { name = "raising", command = { "/bin/cat" }, receive_msg = function() end,
    from_plugin_lines = function() error("bad line", 0) end }
  assert_eq(#spawned, 2, "both processes are registered")
  assert_eq(spawned[1].name, "lines")
  assert_eq(spawned[1].command[1], "/bin/cat")

  actor.invoke_from_plugin_batch("lines", { " not json ", "{}" })
  assert_eq(#batches, 1, "one batch, one call")
  assert_eq(batches[1][1], " not json ", "lines arrive as written")
  assert_eq(batches[1][2], "{}")
  actor.invoke_from_plugin_batch("raising", { "x" })
  assert_eq(#logged, 1, "a raising handler is logged")
  assert_eq(logged[1].summary, "actor: process output dropped")
  assert_eq(logged[1].plugin, "raising")
  actor.invoke_from_plugin_batch("unknown", { "x" })
  assert_eq(#batches, 1, "lines of a process no actor spawned go nowhere")

  local ok, err = pcall(actor.spawn, { name = "deaf", command = { "/bin/cat" }, receive_msg = function() end })
  assert_true(not ok and tostring(err):find("from_plugin_lines", 1, true), "a process nobody reads is refused")
  assert_eq(#spawned, 2, "the refused process is not started")

  actor._reset()
  nefor.plugins, nefor.log.error = previous_plugins, previous_error
end

-- A rejected duplicate spawn leaves the original actor and its line handler in place.
do
  local names, original, replacement = {}, {}, {}
  local previous_plugins, previous_bus = nefor.plugins, nefor.bus
  local subscriptions = 0
  nefor.plugins = { spawn = function(spec)
    assert(not names[spec.name], "duplicate native peer")
    names[spec.name] = true
  end }
  nefor.bus = { on_event = function() subscriptions = subscriptions + 1 end }
  actor.install()
  local function spawn(sink)
    actor.spawn { name = "p", command = { "unused" }, receive_msg = function() end,
      from_plugin_lines = function(lines) sink[#sink + 1] = lines[1] end }
  end
  spawn(original)
  local ok, err = pcall(spawn, replacement)
  assert_eq(ok, false)
  assert_true(tostring(err):find("duplicate native peer", 1, true) ~= nil)
  assert_eq(#actor.actors, 1, "the duplicate is not registered")
  assert_eq(subscriptions, 1, "the duplicate is not subscribed")
  actor.invoke_from_plugin_batch("p", { "line" })
  assert_eq(original[1], "line", "the original handler still reads the process")
  assert_eq(#replacement, 0)
  actor._reset()
  nefor.plugins, nefor.bus = previous_plugins, previous_bus
end

-- Actors own decoded values through nefor.json_copy; a copied [] stays an array.
do
  local decoded = json.decode('{"arguments":[]}')
  local copied = require("nefor.json_copy").copy(decoded)
  assert_true(json.is_array(copied.arguments), "deep-copied [] retains JSON array identity")
  assert_eq(json.encode(copied), '{"arguments":[]}')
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
  tui = { text = identity, column = identity }
  local body = report.body
  local handlers = require("frontend.chat.controller").default_handlers()
  local state, effects = handlers[body.kind](body, { entries = {}, pending = true, turn_started_at = 42 })
  assert_true(state.pending and state.turn_started_at == 42, "report does not settle a turn")
  assert_eq(#effects, 0)
  local widget = require("frontend.chat.entries").render(state.entries[1])
  assert_eq(widget.children[1].content, "✗ Lua actor failed: throwing")
  assert_eq(widget.children[2].content, "  " .. reason)

  reason = string.rep("x", 2047) .. "é"
  dispatch_kind("test.input")
  local clipped = json.decode(_test.calls()[2].payload).body.message
  assert_eq(clipped, string.rep("x", 2047) .. "… (see engine log)")
  assert_eq(logs[4].error, reason, "log retains unclipped error")

  reason = "bad byte: " .. string.char(255)
  dispatch_kind("test.input")
  assert_eq(json.decode(_test.calls()[3].payload).body.message, "bad byte: … (see engine log)")
  assert_eq(logs[5].error, reason)

  failed_delivery(2, { report_correlation, report_correlation })
  assert_eq(#_test.calls(), 3, "a complete batch of reports is log-only")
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
    local failure_body = json.decode(calls[#calls].payload).body
    assert_eq(failure_body.kind, "actor.handler_failed")
    assert_eq(failure_body.message, case.label)
  end

  nefor.engine.try_send = function()
    return nil, { code = "invalid_framing", message = "report admission rejected" }
  end
  local before = #_test.calls()
  dispatch_kind("test.later_input")
  assert_eq(#_test.calls(), before, "admission rejection does not publish")
  assert_eq(received[#received], "test.later_input", "report rejection does not stop dispatch")
  assert_eq(logs[#logs].summary, "actor: handler failure report could not be published")
  assert_eq(logs[#logs].error, "report admission rejected")
end
