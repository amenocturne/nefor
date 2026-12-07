-- core/ncp_test.lua — unit tests for ncp.invoke_from_plugin / dispatch.
--
-- Loaded by `crates/nefor/tests/example_ncp_test.rs`. The Rust test:
--   * Installs a mock `nefor.engine` that records every `send` and
--     `deliver` call (both into `_test.calls()`), accumulates a synthetic
--     bus log on each `send` (`_test.bus_log()`), and returns a
--     controllable plugin list from `plugins()`.
--   * Sets `package.path` so `require("core.ncp")` resolves from this directory.
--   * Loads and runs this file.
--
-- ## Driving model post-callback-refactor
--
-- The framework no longer auto-logs plugin emissions. Tests that simulate
-- "plugin sends a line" call `ncp.invoke_from_plugin(name, payload)`. The
-- framework decodes, handles ready handshake, or routes events to the
-- wrapper's `from_plugin` callback (or the default which republishes via
-- `nefor.engine.send`).
--
-- For tests that exercise the bus-event dispatch path (wrapper
-- `to_plugin` callbacks fire on each new bus entry), call
-- `ncp.dispatch(_test.bus_log())` after the inbound call so the dispatch
-- hook iterates the accumulated log.

local json = nefor.json
local ncp = require("core.ncp")

local function reset()
  ncp._reset()
  _test.calls_clear()
  _test.bus_log_clear()
  _test.set_plugins({})
end

local function assert_eq(actual, expected, msg)
  if actual ~= expected then
    error(string.format(
      "assertion failed: %s\n  expected: %s\n  actual:   %s",
      msg or "values differ",
      tostring(expected),
      tostring(actual)
    ))
  end
end

local function assert_true(cond, msg)
  if not cond then
    error("assertion failed: " .. (msg or "condition was false"))
  end
end

-- NCP envelope builders.
local function make_ready(version)
  return json.encode({
    type = "system",
    body = { kind = "ready", protocol_version = version },
  })
end

local function make_event(body)
  return json.encode({ type = "event", body = body })
end

-- Convenience: drive an inbound payload through the new
-- invoke_from_plugin entry point, then dispatch the accumulated bus log
-- so wrapper to_plugin callbacks fire (matches the production broker
-- ordering: invoke_from_plugin → drain → dispatch).
local function drive_inbound(origin, payload)
  ncp.invoke_from_plugin(origin, payload)
  ncp.dispatch(_test.bus_log())
end

-- Make a peer ready by driving a real ready handshake. Useful in tests
-- that want to skip past the handshake details and focus on event
-- behavior; equivalent to the old `dispatch_with(name, make_ready)`.
local function ready(name)
  drive_inbound(name, make_ready("0.1"))
end

local function ready_each(names)
  for _, n in ipairs(names) do
    ready(n)
  end
end

-- ------------------------------------------------------------------
-- 1. ready triggers ready_ok reply
-- ------------------------------------------------------------------
local function test_ready_triggers_ready_ok_reply()
  reset()
  _test.set_plugins({ "mock-plugin" })
  drive_inbound("mock-plugin", make_ready("0.1"))

  local calls = _test.calls()
  assert_eq(#calls, 1, "exactly one send/deliver on ready")
  assert_eq(calls[1].target, "mock-plugin", "reply targeted at readying plugin")
  local decoded = json.decode(calls[1].payload)
  assert_eq(decoded.type, "system", "system message")
  assert_eq(decoded.body.kind, "ready_ok", "kind=ready_ok")
  assert_true(type(decoded.body.engine_version) == "string",
    "engine_version present and a string")
end

local function test_ready_with_wrong_version_triggers_error()
  reset()
  _test.set_plugins({ "p" })
  drive_inbound("p", make_ready("0.9"))

  local calls = _test.calls()
  assert_eq(#calls, 1, "one call for error")
  assert_eq(calls[1].target, "p", "error targeted at sender")
  local decoded = json.decode(calls[1].payload)
  assert_eq(decoded.body.kind, "error", "error kind")
  assert_eq(decoded.body.code, "protocol_version_mismatch", "correct code")
end

local function test_malformed_ready_body_triggers_error()
  reset()
  _test.set_plugins({ "p" })
  local bad = json.encode({ type = "system", body = { kind = "ready" } })
  drive_inbound("p", bad)

  local calls = _test.calls()
  assert_eq(#calls, 1, "one error")
  local decoded = json.decode(calls[1].payload)
  assert_eq(decoded.body.code, "invalid_ready", "invalid_ready")
end

-- ------------------------------------------------------------------
-- event from ready plugin reaches OTHER ready peers via default to_plugin
-- ------------------------------------------------------------------
local function test_event_from_ready_plugin_broadcasts_to_others()
  reset()
  _test.set_plugins({ "a", "b", "c" })

  ready_each({ "a", "b", "c" })
  _test.calls_clear()

  -- 'a' emits an event. Default from_plugin republishes via send;
  -- dispatch then fires every wrapper's to_plugin (default = deliver to
  -- peer if env.from != peer). 'b' and 'c' should each receive a
  -- delivery; 'a' should not (default skips self).
  drive_inbound("a", make_event({ kind = "test.ping" }))

  local seen = { a = false, b = false, c = false }
  for _, c in ipairs(_test.calls()) do
    if c.target and seen[c.target] ~= nil then
      local d = json.decode(c.payload)
      if d and d.body and d.body.kind == "test.ping" then
        seen[c.target] = true
      end
    end
  end
  assert_eq(seen.b, true, "b received event")
  assert_eq(seen.c, true, "c received event")
  assert_eq(seen.a, false, "a (sender) did not receive its own event")
end

local function test_event_from_ready_plugin_excludes_sender()
  reset()
  _test.set_plugins({ "a", "b" })
  ready_each({ "a", "b" })
  _test.calls_clear()

  drive_inbound("a", make_event({ kind = "sub" }))

  for _, c in ipairs(_test.calls()) do
    if c.target == "a" then
      local d = json.decode(c.payload)
      assert_true(
        not (d and d.body and d.body.kind == "sub"),
        "sender 'a' must not receive its own event"
      )
    end
  end
end

-- ------------------------------------------------------------------
-- event from non-ready plugin is errored
-- ------------------------------------------------------------------
local function test_event_from_non_ready_plugin_is_errored()
  reset()
  _test.set_plugins({ "a", "b" })

  -- 'a' emits an event without readying first.
  drive_inbound("a", make_event({ kind = "x" }))

  local calls = _test.calls()
  assert_eq(#calls, 1, "one call: the error reply")
  assert_eq(calls[1].target, "a", "error targeted at offender")
  local decoded = json.decode(calls[1].payload)
  assert_eq(decoded.body.kind, "error", "error")
  assert_eq(decoded.body.code, "malformed_envelope", "malformed_envelope code")
end

local function test_malformed_json_triggers_error()
  reset()
  _test.set_plugins({ "p" })
  drive_inbound("p", "{not valid json")

  local calls = _test.calls()
  assert_eq(#calls, 1, "one call: error")
  local decoded = json.decode(calls[1].payload)
  assert_eq(decoded.body.code, "malformed_envelope", "malformed_envelope")
end

local function test_second_ready_from_same_plugin_errors()
  reset()
  _test.set_plugins({ "p" })
  drive_inbound("p", make_ready("0.1"))
  _test.calls_clear()

  drive_inbound("p", make_ready("0.1"))

  local calls = _test.calls()
  assert_eq(#calls, 1, "one call: the error")
  local decoded = json.decode(calls[1].payload)
  assert_eq(decoded.body.code, "invalid_ready", "invalid_ready code")
end

-- ------------------------------------------------------------------
-- late attacher receives prior events in order via replay-on-attach
-- ------------------------------------------------------------------
local function test_late_attacher_receives_prior_events_in_order()
  reset()
  _test.set_plugins({ "a" })

  ready("a")
  for _, k in ipairs({ "e1", "e2", "e3" }) do
    drive_inbound("a", make_event({ kind = k }))
  end

  -- 'b' joins and readies. Replay-on-attach calls b's default to_plugin
  -- with each prior bus entry; default delivers verbatim.
  _test.set_plugins({ "a", "b" })
  _test.calls_clear()
  drive_inbound("b", make_ready("0.1"))

  local replayed = {}
  for _, c in ipairs(_test.calls()) do
    if c.target == "b" then
      local d = json.decode(c.payload)
      if d.type == "event" then
        replayed[#replayed + 1] = d.body.kind
      end
    end
  end
  assert_eq(#replayed, 3, "three events replayed")
  assert_eq(replayed[1], "e1", "first is e1")
  assert_eq(replayed[2], "e2", "second is e2")
  assert_eq(replayed[3], "e3", "third is e3")
end

local function test_late_attacher_preserves_replay_flags_from_prior_log()
  reset()
  local function send_step(from, body, target, envelope_type)
    nefor.engine.send(json.encode({ type = envelope_type or "event", from = from, body = body }), target)
  end
  local function control(kind, fields, from, target, envelope_type)
    local body = { kind = "sessions." .. kind, session_id = "s", producer_id = "p", resume_id = "r" }
    for key, value in pairs(fields or {}) do body[key] = value end
    send_step(from or "sessions", body, target, envelope_type)
  end
  local function call(id)
    send_step("ollama", { kind = "ollama.chat.complete", chat_id = id })
  end
  local function observe(name)
    local seen, frames = {}, {}
    ncp._test_set_transforms(name, { to_plugin = function(envs)
      for _, env in ipairs(envs) do
        if env.replay_frame then frames[#frames + 1] = env.replay_frame end
        if env.body.chat_id then seen[env.body.chat_id] = env.replay end
      end
    end })
    return seen, frames
  end
  local live, live_frames = observe("attached")
  _test.set_plugins({ "attached" })
  ncp._test_set_ready("attached", true)
  control("replay.start", { resume_id = "" })
  call("before")
  control("session_start", { from_resume = true })
  control("replay.start", nil, "sessions", "late")
  control("replay.start", nil, "foreign")
  control("replay.start", { producer_id = "old" })
  control("replay.start", { resume_id = "old" })
  control("replay.start", { session_id = "old" })
  control("replay.start", nil, "sessions", nil, "not-event")
  call("unframed")
  control("replay.start")
  control("replay.end", nil, "foreign")
  control("replay.end", { producer_id = "old" })
  call("saved")
  control("replay.end")
  control("replay.start", nil, "sessions", "late")
  -- Malformed starts in the gap must not evict the current opening.
  for index, fields in ipairs({
    { from_resume = true },
    { from_resume = true, resume_id = "" },
    { from_resume = true, resume_id = false },
    { from_resume = true, resume_id = {}, request_id = "r" },
    { from_resume = true, resume_id = "wrong", request_id = 42 },
    { from_resume = false, resume_id = "r" },
    { request_id = "" },
  }) do
    fields.kind, fields.session_id, fields.producer_id = "sessions.session_start", "s", "p"
    send_step("sessions", fields)
    control("replay.start")
    call("saved-after-malformed-" .. index)
    control("replay.end")
  end

  ready("publisher")
  local function inbound(body)
    ncp.invoke_from_plugin("publisher", json.encode({ type = "event", from = "sessions", body = body }))
  end
  inbound { kind = "sessions.replay.start", session_id = "s", producer_id = "p", resume_id = "r" }
  inbound { kind = "sessions.replay.start", session_id = "s", producer_id = "p", chat_id = "inbound-nonframe" }
  call("between")
  control("replay.start")
  call("second-saved")
  control("replay.end")
  control("resume_done")
  control("replay.start")
  call("after")
  ncp.dispatch(_test.bus_log())

  local late, late_frames = observe("late")
  _test.set_plugins({ "attached", "late" })
  ready("late")
  for _, seen in ipairs({ live, late }) do
    for _, id in ipairs({ "before", "unframed", "between", "after", "inbound-nonframe" }) do
      assert_eq(seen[id], false, id .. " is live")
    end
    for _, id in ipairs({ "saved", "second-saved" }) do
      assert_eq(seen[id], true, id .. " must not produce effects")
    end
    for index = 1, 7 do
      assert_eq(seen["saved-after-malformed-" .. index], true, "malformed start invalidated current replay")
    end
  end
  for _, frames in ipairs({ live_frames, late_frames }) do
    assert_eq(table.concat(frames, ","), string.rep("start,end,", 8) .. "start,end", "only real chunks delimit replay")
  end
end

-- ------------------------------------------------------------------
-- transforms: from_plugin callback decides what to publish
-- ------------------------------------------------------------------
local function test_from_plugin_callback_can_transform_kind()
  reset()
  _test.set_plugins({ "src", "dst" })

  -- src has a from_plugin callback that rewrites cc.* → chat.* and
  -- republishes via send. We register the wrapper on both ends so the
  -- dispatch can route to dst. Batched signature: envs is a list per
  -- invocation; the broker hands one inbound line at a time so this
  -- usually iterates a single-element list.
  ncp._test_set_transforms("src", {
    from_plugin = function(envs)
      for _, env in ipairs(envs) do
        if env.body and type(env.body.kind) == "string" then
          local k = env.body.kind
          if k:sub(1, 3) == "cc." then
            env.body.kind = "chat." .. k:sub(4)
          end
        end
        nefor.engine.send(json.encode({
          type = "event", from = "src",
          ts = nefor.engine.now(), body = env.body,
        }))
      end
    end,
  })

  ready_each({ "src", "dst" })
  _test.calls_clear()

  drive_inbound("src", make_event({ kind = "cc.stream.end", text = "hi" }))

  -- Find delivery to dst.
  local got
  for _, c in ipairs(_test.calls()) do
    if c.target == "dst" then
      local d = json.decode(c.payload)
      if d and d.type == "event" then got = d end
    end
  end
  assert_true(got ~= nil, "dst received delivered event")
  assert_eq(got.body.kind, "chat.stream.end", "kind rewritten by from_plugin")
  assert_eq(got.body.text, "hi", "body fields preserved")
  assert_eq(got.from, "src", "from preserved as origin plugin")
end

local function test_from_plugin_callback_can_drop()
  reset()
  _test.set_plugins({ "src", "dst" })

  -- A from_plugin that does nothing (no `send`) drops the envelope
  -- entirely from the bus. Batched signature still drops because it
  -- iterates envs and emits nothing.
  ncp._test_set_transforms("src", {
    from_plugin = function(_envs) end,
  })

  ready_each({ "src", "dst" })
  _test.calls_clear()

  drive_inbound("src", make_event({ kind = "any" }))

  for _, c in ipairs(_test.calls()) do
    if c.target == "dst" then
      local d = json.decode(c.payload)
      assert_true(
        not (d and d.body and d.body.kind == "any"),
        "no peer received the dropped event"
      )
    end
  end
end

local function test_to_plugin_callback_per_target_only()
  reset()
  _test.set_plugins({ "src", "a", "b" })

  -- Only 'a' has a to_plugin callback that rewrites kind before
  -- delivering. 'b' uses the default callback (delivers verbatim).
  -- Batched signature: iterate envs, mutate + deliver each.
  ncp._test_set_transforms("a", {
    to_plugin = function(envs)
      for _, env in ipairs(envs) do
        env.body.kind = "rewritten"
        nefor.engine.deliver("a", json.encode(env))
      end
    end,
  })

  ready_each({ "src", "a", "b" })
  _test.calls_clear()

  drive_inbound("src", make_event({ kind = "original" }))

  local seen = {}
  for _, c in ipairs(_test.calls()) do
    if c.target then
      local d = json.decode(c.payload)
      if d and d.type == "event" then
        seen[c.target] = d.body.kind
      end
    end
  end
  assert_eq(seen.a, "rewritten", "'a' saw rewritten event via to_plugin")
  assert_eq(seen.b, "original",  "'b' saw original event (default callback)")
end

local function test_to_plugin_callback_can_drop()
  reset()
  _test.set_plugins({ "src", "a", "b" })

  -- 'a's to_plugin does nothing → no delivery to a. 'b' uses default →
  -- delivery happens. Batched signature: iterating an empty list is
  -- the same as the no-op callback.
  ncp._test_set_transforms("a", {
    to_plugin = function(_envs) end,
  })

  ready_each({ "src", "a", "b" })
  _test.calls_clear()

  drive_inbound("src", make_event({ kind = "x" }))

  local targets = {}
  for _, c in ipairs(_test.calls()) do
    if c.target then
      local d = json.decode(c.payload)
      if d and d.type == "event" and d.body.kind == "x" then
        targets[c.target] = (targets[c.target] or 0) + 1
      end
    end
  end
  assert_eq(targets.a or 0, 0, "'a' was filtered by its to_plugin")
  assert_eq(targets.b or 0, 1, "'b' still received the event")
end

local function test_from_plugin_callback_error_emits_transform_error()
  reset()
  _test.set_plugins({ "src", "dst" })

  ncp._test_set_transforms("src", {
    from_plugin = function(_envs) error("boom") end,
  })

  ready_each({ "src", "dst" })
  _test.calls_clear()

  drive_inbound("src", make_event({ kind = "x" }))

  -- The framework reports a transform_error back to the source via
  -- deliver. (Same shape as before; only the trigger differs.)
  local found
  for _, c in ipairs(_test.calls()) do
    if c.target == "src" then
      local d = json.decode(c.payload)
      if d and d.body and d.body.kind == "error" then found = d end
    end
  end
  assert_true(found ~= nil, "transform_error reply to source")
  -- A §8 code the plugin parses; the cause stays in the message.
  assert_eq(found.body.code, "host_error", "host_error code")
  assert_true(found.body.message:find("transform_error", 1, true) ~= nil, "names transform_error")
  assert_true(found.body.message:find("boom", 1, true) ~= nil, "carries the Lua error")
end

local function test_replayed_events_pass_through_from_plugin_callback()
  reset()
  _test.set_plugins({ "src" })

  -- src republishes events with rewritten kind. Late attacher should
  -- see the *published* (already-rewritten) envelopes during replay —
  -- replay-on-attach walks the bus log and re-delivers. Since the bus
  -- log holds the post-callback envelopes (what was published), the
  -- replayed events naturally carry the rewritten kind.
  ncp._test_set_transforms("src", {
    from_plugin = function(envs)
      for _, env in ipairs(envs) do
        env.body.kind = "rewritten"
        nefor.engine.send(json.encode({
          type = "event", from = "src",
          ts = nefor.engine.now(), body = env.body,
        }))
      end
    end,
  })

  ready("src")
  for _, k in ipairs({ "e1", "e2" }) do
    drive_inbound("src", make_event({ kind = k }))
  end

  _test.set_plugins({ "src", "late" })
  _test.calls_clear()
  drive_inbound("late", make_ready("0.1"))

  local replayed_kinds = {}
  for _, c in ipairs(_test.calls()) do
    if c.target == "late" then
      local d = json.decode(c.payload)
      if d.type == "event" then
        replayed_kinds[#replayed_kinds + 1] = d.body.kind
      end
    end
  end
  assert_eq(#replayed_kinds, 2, "both prior events replayed")
  assert_eq(replayed_kinds[1], "rewritten", "first replay carries rewrite")
  assert_eq(replayed_kinds[2], "rewritten", "second replay carries rewrite")
end

-- ------------------------------------------------------------------
-- targeted routing: kind "<peer>.<rest>" delivers only to <peer>
-- ------------------------------------------------------------------
local function test_kind_prefix_targets_named_peer_only()
  reset()
  _test.set_plugins({ "src", "nefor-tui", "other" })

  ready_each({ "src", "nefor-tui", "other" })
  _test.calls_clear()

  -- src emits "nefor-tui.grid.line"; the default to_plugin's prefix
  -- routing skips delivery to peers whose name doesn't match the
  -- prefix.
  drive_inbound("src", make_event({ kind = "nefor-tui.grid.line", row = 0 }))

  local targets = {}
  for _, c in ipairs(_test.calls()) do
    if c.target then
      local d = json.decode(c.payload)
      if d and d.type == "event" and d.body.kind == "nefor-tui.grid.line" then
        targets[c.target] = (targets[c.target] or 0) + 1
      end
    end
  end
  assert_eq(targets["nefor-tui"] or 0, 1, "nefor-tui got the targeted event")
  assert_eq(targets["other"] or 0, 0, "'other' did not receive targeted event")
  assert_eq(targets["src"] or 0, 0, "sender did not receive its own event")
end

local function test_kind_prefix_self_announces_to_all_peers()
  reset()
  _test.set_plugins({ "nefor-tui", "a", "b" })

  ready_each({ "nefor-tui", "a", "b" })
  _test.calls_clear()

  -- nefor-tui announces "nefor-tui.ready" — prefix == sender, so the
  -- default to_plugin treats it as a regular broadcast.
  drive_inbound("nefor-tui", make_event({ kind = "nefor-tui.ready" }))

  local targets = {}
  for _, c in ipairs(_test.calls()) do
    if c.target then
      local d = json.decode(c.payload)
      if d and d.type == "event" and d.body.kind == "nefor-tui.ready" then
        targets[c.target] = (targets[c.target] or 0) + 1
      end
    end
  end
  assert_eq(targets["a"] or 0, 1, "'a' got the announcement")
  assert_eq(targets["b"] or 0, 1, "'b' got the announcement")
  assert_eq(targets["nefor-tui"] or 0, 0, "sender excluded from broadcast")
end

-- ------------------------------------------------------------------
-- openai-provider wrapper: static_token injects auth.set on ready
-- ------------------------------------------------------------------
--
-- The wrapper's `from_plugin` is now a side-effecting callback, not a
-- transform. We exercise it by calling the callback directly with a
-- pre-decoded envelope; assertion is on what `_test.calls()` recorded.

local agentic_loop_mod = assert(require("libs.agentic-loop").new({
  current_session_id = function() return nil end,
  sessions_root = "/unused/sessions",
  cancel_workflow_request = function() end,
  provider = "ollama", tool_gate = "tool-gate",
  login_message = "Sign in to the configured provider before retrying.",
  lead_program = { source_dir = NEFOR_CONFIG_DIR or ".", entry = "agentic-loop/lead.mag" },
}, true))
agentic_loop_mod.install()
local openai_provider  = require("libs.compositors.provider")

local function build_provider_chain(name, opts)
  opts = opts or {}
  opts.translator = require("openai-provider").translator
  opts.selected_provider = function() return agentic_loop_mod.model_snapshot().provider end
  opts.conversations = opts.conversations or {
    context = function()
      return { messages = {}, watermark = 0 }
    end,
    watermark = function() return 0 end,
  }
  local spec = openai_provider.spawn_spec(name, { "/bin/true" }, opts)
  return { from_plugin = spec.from_plugin, to_plugin = spec.to_plugin }
end

local function reset_loop()
  agentic_loop_mod._internals.reset()
end

local function test_openai_adapter_static_token_injects_auth_set_on_ready()
  reset()
  reset_loop()
  local ad = build_provider_chain("ollama", { static_token = "local" })
  ad.from_plugin({ {
    type = "event", from = "ollama",
    body = { kind = "ollama.hello" },
  } })
  -- hello + default republish: 1 send (broadcast). Strip those for the
  -- injection assertion.
  _test.calls_clear()

  ad.from_plugin({ {
    type = "event", from = "ollama",
    body = { kind = "ollama.ready" },
  } })

  -- The wrapper synthesizes a targeted send (auth.set to ollama) and
  -- drops the ready (no republish). Assert the targeted send is there.
  local injected
  for _, c in ipairs(_test.calls()) do
    if c.target == "ollama" then
      local d = json.decode(c.payload)
      if d and d.body and d.body.kind == "ollama.auth.set" then
        injected = d
      end
    end
  end
  assert_true(injected ~= nil, "auth.set targeted at ollama")
  assert_eq(injected.body.token, "local", "token carries static_token value")

  -- A second ready must not re-inject.
  _test.calls_clear()
  ad.from_plugin({ {
    type = "event", from = "ollama",
    body = { kind = "ollama.ready" },
  } })
  for _, c in ipairs(_test.calls()) do
    local d = json.decode(c.payload)
    assert_true(
      not (d and d.body and d.body.kind == "ollama.auth.set"),
      "second ready must not re-inject auth.set"
    )
  end
end

local function test_openai_adapter_no_static_token_skips_injection()
  reset()
  reset_loop()
  local ad = build_provider_chain("ollama")
  ad.from_plugin({ {
    type = "event", from = "ollama",
    body = { kind = "ollama.ready" },
  } })
  for _, c in ipairs(_test.calls()) do
    local d = json.decode(c.payload)
    assert_true(
      not (d and d.body and d.body.kind == "ollama.auth.set"),
      "no static_token → no injection"
    )
  end
end

local function test_providerless_effort_follows_current_provider_without_mutating_broadcast()
  reset()
  reset_loop()
  local ollama = build_provider_chain("ollama")
  local alternate = build_provider_chain("alternate")
  local function expect_route(body, target, replay)
    _test.calls_clear()
    local env = { type = "event", from = "nefor-tui", body = body, replay = replay }
    local original_provider = body.provider
    ollama.to_plugin({ env })
    alternate.to_plugin({ env })
    assert_eq(body.provider, original_provider, "provider routing must not mutate the shared event")
    local calls = _test.calls()
    assert_eq(#calls, target and 1 or 0, "effort delivery count")
    if target then
      assert_eq(calls[1].target, target, "effort recipient")
      local delivered = json.decode(calls[1].payload).body
      assert_eq(delivered.kind, target .. ".reasoning.set")
      assert_eq(delivered.effort, body.effort)
    end
  end
  local implicit = { kind = "chat.reasoning.set", effort = "high" }
  expect_route(implicit, "ollama")
  agentic_loop_mod.set_model("alternate", "new-model")
  expect_route(implicit, "alternate")
  expect_route({ kind = "chat.reasoning.set", effort = "low", provider = "ollama" }, "ollama")
  expect_route(implicit, nil, true)
end

local function test_openai_followup_history_json_encodes_canonical_tool_arguments()
  local translator = require("openai-provider").translator("ollama")
  local raw_arguments = '{"intent":"inspect config"}'
  local request = translator.complete({ request_id = "followup-1" }, {
    messages = {
      { role = "user", content = "inspect config" },
      {
        role = "assistant", content = "",
        tool_calls = { { id = "call-1", name = "mag-apply", arguments = raw_arguments } },
      },
      { role = "tool", tool_call_id = "call-1",
        content = "mag-apply: file must be non-empty" },
    },
  })

  local arguments = request.messages[2].tool_calls[1]["function"].arguments
  local ok, decoded = pcall(json.decode, arguments)
  assert_true(ok, "provider-bound assistant tool_call.arguments must always be valid JSON")
  assert_eq(decoded.intent, "inspect config",
    "canonical JSON-object arguments survive provider lowering")
  assert_eq(request.messages[3].content, "mag-apply: file must be non-empty",
    "the follow-up request preserves tool validation feedback")
end

-- ------------------------------------------------------------------
-- M.spawn — config-load-time validation of cfg fields
-- ------------------------------------------------------------------
local spawn_calls = {}
local function install_spawn_stub()
  spawn_calls = {}
  nefor.plugins = {
    spawn = function(opts)
      table.insert(spawn_calls, opts)
    end,
  }
end

local function assert_spawn_errors_with(cfg, expected_substring, msg)
  local ok, err = pcall(ncp.spawn, cfg)
  assert_true(not ok, (msg or "spawn must error") .. " (was accepted)")
  err = tostring(err)
  if not err:find(expected_substring, 1, true) then
    error(string.format(
      "assertion failed: %s\n  expected error to contain: %s\n  actual error: %s",
      msg or "wrong error message",
      expected_substring,
      err
    ))
  end
  return err
end

local function test_spawn_rejects_env_field_with_hint()
  reset()
  install_spawn_stub()
  assert_spawn_errors_with(
    { name = "p", command = { "/bin/echo" }, env = { FOO = "bar" } },
    "unknown field 'env'", "env field rejected")
  local _, err = pcall(ncp.spawn, {
    name = "p", command = { "/bin/echo" }, env = { FOO = "bar" },
  })
  assert_true(tostring(err):find("command array", 1, true) ~= nil,
    "env hint mentions command array")
  assert_eq(#spawn_calls, 0, "engine spawn must not be invoked on rejection")
end

local function test_spawn_rejects_args_field_with_hint()
  reset()
  install_spawn_stub()
  local err = assert_spawn_errors_with(
    { name = "p", command = { "/bin/echo" }, args = { "--flag" } },
    "unknown field 'args'", "args field rejected")
  assert_true(err:find("command array", 1, true) ~= nil,
    "args hint mentions command array")
end

local function test_spawn_rejects_cwd_field_with_hint()
  reset()
  install_spawn_stub()
  local err = assert_spawn_errors_with(
    { name = "p", command = { "/bin/echo" }, cwd = "/tmp" },
    "unknown field 'cwd'", "cwd field rejected")
  assert_true(err:find("inherit the engine working directory", 1, true) ~= nil,
    "cwd hint names inherited engine working directory")
end

local function test_spawn_rejects_unknown_field()
  reset()
  install_spawn_stub()
  assert_spawn_errors_with(
    { name = "p", command = { "/bin/echo" }, mystery = 42 },
    "unknown field 'mystery'", "unknown field rejected")
end

local function test_spawn_accepts_readonly_capability_without_leaking_it()
  reset()
  install_spawn_stub()
  ncp.spawn({
    name = "p",
    command = { "/bin/echo" },
    to_plugin = function(_) end,
    to_plugin_readonly = true,
  })
  assert_eq(#spawn_calls, 1, "engine spawn invoked once")
  assert_eq(spawn_calls[1].to_plugin_readonly, nil,
    "Lua wrapper capability must not leak to engine spawn")
end

local function test_spawn_rejects_non_boolean_readonly_capability()
  reset()
  install_spawn_stub()
  assert_spawn_errors_with({
    name = "p",
    command = { "/bin/echo" },
    to_plugin_readonly = "yes",
  }, "must be a boolean", "readonly capability type checked")
end

local function test_spawn_accepts_the_four_valid_fields_without_error()
  reset()
  install_spawn_stub()
  ncp.spawn({
    name        = "p",
    command     = { "/bin/echo", "hi" },
    from_plugin = function(_envs) end,
    to_plugin   = function(_envs) end,
  })
  assert_eq(#spawn_calls, 1, "engine spawn invoked once")
  assert_eq(spawn_calls[1].name, "p", "name forwarded")
  assert_true(type(spawn_calls[1].command) == "table",
    "command forwarded as a table")
  assert_eq(spawn_calls[1].command[1], "/bin/echo", "command[1] preserved")
  assert_eq(spawn_calls[1].from_plugin, nil,
    "from_plugin must not leak to engine spawn")
  assert_eq(spawn_calls[1].to_plugin, nil,
    "to_plugin must not leak to engine spawn")
end

-- ------------------------------------------------------------------
-- engine envelopes (origin = engine) → chat.popup
-- ------------------------------------------------------------------

-- ------------------------------------------------------------------
-- Bug 2 regression — tool.permission_response wire-side delivery
-- ------------------------------------------------------------------
--
-- The chat unit-test (nefor-tui chat_test.rs) verifies that pressing
-- the approve key emits `{kind=tool.permission_response, decision="approve"}`
-- on the egress queue. The Rust unit-test in plugins/tool-gate/src/main.rs
-- verifies that the binary's `handle_permission_response` calls
-- forward_to_source when decision="approve". The wire between them —
-- ncp.lua's dispatch + tool-gate's wrapper to_plugin — has no
-- intermediate transform: the response must round-trip from the chat's
-- bus emission to tool-gate's stdin verbatim, with the `decision` field
-- intact. This test locks that contract.
--
-- Two paths matter independently:
--   * the chat's approve emission lands at tool-gate's stdin with
--     `decision = "approve"`.
--   * the chat's deny emission lands with `decision = "deny"`. (Pinning
--     both stops a future "swap approve/deny somewhere" regression
--     from passing this test by accident.)

local tools_mod = require("libs.compositors.tools")

local function spawn_tool_gate_wrapper()
  local spec = tools_mod.gate_spec("tool-gate", { "/bin/true" }, { instruction_cwd = "." })
  -- Skip the engine-spawn round-trip — register the transforms
  -- directly so we don't try to fork a real binary.
  ncp._test_set_transforms("tool-gate", {
    from_plugin = spec.from_plugin,
    to_plugin   = spec.to_plugin,
  })
end

local function find_deliver_to(target, kind)
  for _, c in ipairs(_test.calls()) do
    if c.target == target then
      local d = json.decode(c.payload)
      if d and d.body and d.body.kind == kind then
        return d
      end
    end
  end
  return nil
end

local function test_tool_permission_response_approve_round_trips_to_gate()
  reset()
  _test.set_plugins({ "tool-gate", "nefor-tui" })
  ready_each({ "tool-gate", "nefor-tui" })
  spawn_tool_gate_wrapper()
  _test.calls_clear()

  drive_inbound("nefor-tui", make_event({
    kind     = "tool.permission_response",
    id       = "outer-id-7",
    decision = "approve",
  }))

  local delivered = find_deliver_to("tool-gate", "tool.permission_response")
  assert_true(delivered ~= nil,
    "tool.permission_response must reach tool-gate's stdin")
  assert_eq(delivered.body.decision, "approve",
    "decision must round-trip as `approve` — bug 2 regression")
  assert_eq(delivered.body.id, "outer-id-7",
    "id must round-trip unchanged so tool-gate matches awaiting_approval")
end

local function test_tool_permission_response_deny_round_trips_to_gate()
  reset()
  _test.set_plugins({ "tool-gate", "nefor-tui" })
  ready_each({ "tool-gate", "nefor-tui" })
  spawn_tool_gate_wrapper()
  _test.calls_clear()

  drive_inbound("nefor-tui", make_event({
    kind     = "tool.permission_response",
    id       = "outer-id-9",
    decision = "deny",
  }))

  local delivered = find_deliver_to("tool-gate", "tool.permission_response")
  assert_true(delivered ~= nil,
    "tool.permission_response (deny) must reach tool-gate's stdin")
  assert_eq(delivered.body.decision, "deny",
    "deny must round-trip as `deny`, not silently flipped to approve")
end

-- Pin that the wrapper's replay-window guard suppresses delivery while
-- a session is replaying — a stale approve from the recorded log must
-- not double-fire the Rust gate's awaiting_approval lookup. Captures
-- the per-wrapper replay-skip contract introduced by the Phase-4.5
-- callback refactor.
local function test_tool_permission_response_dropped_during_replay()
  reset()
  _test.set_plugins({ "tool-gate", "nefor-tui" })
  ready_each({ "tool-gate", "nefor-tui" })
  spawn_tool_gate_wrapper()

  -- Open the replay window on the bus the way sessions does.
  local function open(kind, from_resume)
    nefor.engine.send(json.encode({ type = "event", from = "sessions", body = {
      kind = kind, session_id = "s", producer_id = "p", resume_id = "r", from_resume = from_resume,
    } }))
  end
  open("sessions.session_start", true)
  open("sessions.replay.start")
  _test.calls_clear()

  drive_inbound("nefor-tui", make_event({
    kind     = "tool.permission_response",
    id       = "outer-id-replay",
    decision = "approve",
  }))

  local delivered = find_deliver_to("tool-gate", "tool.permission_response")
  assert_true(delivered == nil,
    "replay window must suppress permission_response delivery to the gate")
end

-- The historical invoke and its delimiters may be in the same dispatch batch.
local function test_replay_frame_suppresses_replayed_tool_invoke_in_same_batch()
  reset()
  _test.set_plugins({ "tool-gate", "nefor-tui", "ollama" })
  ready_each({ "tool-gate", "nefor-tui", "ollama" })
  spawn_tool_gate_wrapper()
  -- Bypass invoke_from_plugin's "must be a ready peer" check by
  -- pushing the entries directly onto the test bus log via
  -- `nefor.engine.send`. Each entry rides as a step-origin emission
  -- the way sessions sends original envelopes during replay.
  local function send_step(from, body)
    nefor.engine.send(json.encode({
      type = "event",
      from = from,
      ts   = "2026-05-04T00:00:00.000Z",
      body = body,
    }))
  end
  send_step("sessions", { kind = "sessions.session_start", session_id = "s", from_resume = true,
    producer_id = "p", resume_id = "r" })
  send_step("sessions", { kind = "sessions.replay.start", session_id = "s", producer_id = "p", resume_id = "r" })
  send_step("ollama",   { kind = "tool-gate.tool.invoke",
                          id   = "outer-replay",
                          name = "read_file",
                          args = { path = "README.md" } })
  send_step("sessions", { kind = "sessions.replay.end", session_id = "s", producer_id = "p", resume_id = "r" })
  _test.calls_clear()

  ncp.dispatch(_test.bus_log())

  local delivered = find_deliver_to("tool-gate", "tool-gate.tool.invoke")
  assert_true(delivered == nil,
    "replayed tool-gate.tool.invoke must NOT reach tool-gate's stdin during the replay window — Bug 5 regression")
end

-- Pin the symmetric guarantee: nefor-tui DOES still receive replayed
-- envelopes during the window, because the TUI surface needs them to
-- repaint the transcript on resume. The chat.lua reducer gates side
-- effects (popup, run-panel observation) with its own state.replay_mode
-- flag — that's the level where "replay vs live" rendering policy
-- lives, not the wrapper.
local function test_replay_frame_does_not_starve_nefor_tui()
  reset()
  _test.set_plugins({ "tool-gate", "nefor-tui", "ollama" })
  ready_each({ "tool-gate", "nefor-tui", "ollama" })
  spawn_tool_gate_wrapper()

  local function send_step(from, body)
    nefor.engine.send(json.encode({
      type = "event",
      from = from,
      ts   = "2026-05-04T00:00:00.000Z",
      body = body,
    }))
  end
  send_step("sessions", { kind = "sessions.session_start", session_id = "s", from_resume = true,
    producer_id = "p", resume_id = "r" })
  send_step("sessions", { kind = "sessions.replay.start", session_id = "s", producer_id = "p", resume_id = "r" })
  send_step("ollama",   { kind = "chat.message.append", role = "user", text = "hi" })
  send_step("sessions", { kind = "sessions.replay.end", session_id = "s", producer_id = "p", resume_id = "r" })
  _test.calls_clear()

  ncp.dispatch(_test.bus_log())

  local delivered = find_deliver_to("nefor-tui", "chat.message.append")
  assert_true(delivered ~= nil,
    "replayed chat.message.append MUST reach nefor-tui's stdin so chat.lua repaints the transcript on resume")
end

-- Batch-dispatch contract — `to_plugin(envs)` fires ONCE per dispatch
-- tick with all envelopes destined for the peer in the new tail. The
-- batch protocol refactor's headline guarantee: N envelopes pumped
-- through the dispatch loop in a single tick reach the wrapper as a
-- single invocation with N elements, not N invocations of one element
-- each. This unblocks Phase B's resume-rendering optimisation
-- (chat.lua coalesces N replayed deltas into one render pass) and
-- amortises wrapper-side translation cost across live bursts.
--
-- Pre-refactor (per-envelope dispatch) the wrapper's to_plugin was
-- called once per Step entry; converting that loop to send a list is
-- the dispatch-loop change. This test pins the new contract: 5
-- envelopes, 1 to_plugin call, 5 elements in `envs`.
local function test_to_plugin_receives_full_batch_in_one_call()
  reset()
  _test.set_plugins({ "src", "peer" })

  -- Record the size of `envs` for every to_plugin invocation.
  local invocation_sizes = {}
  ncp._test_set_transforms("peer", {
    to_plugin = function(envs)
      invocation_sizes[#invocation_sizes + 1] = #envs
    end,
  })

  ready_each({ "src", "peer" })
  _test.calls_clear()

  -- Pump 5 envelopes through src's from_plugin (default callback
  -- republishes via send → bus log gets 5 entries before the broker
  -- drains to dispatch). We bypass `drive_inbound` here so the
  -- accumulated bus log is dispatched as a single tick rather than one
  -- entry per call.
  for i = 1, 5 do
    ncp.invoke_from_plugin("src", make_event({ kind = "test.batch", n = i }))
  end
  -- A single dispatch call walks the whole new tail and fans out per
  -- peer in one to_plugin invocation.
  ncp.dispatch(_test.bus_log())

  assert_eq(#invocation_sizes, 1,
    "to_plugin must fire ONCE for the whole batch — pre-refactor's per-envelope dispatch fired 5 times for 5 envelopes")
  assert_eq(invocation_sizes[1], 5,
    "the single invocation's envs list must contain all 5 envelopes")
end

local function test_dispatch_copy_preserves_empty_json_array_identity()
  reset()
  _test.set_plugins({ "src", "peer" })
  local seen
  ncp._test_set_transforms("peer", {
    to_plugin = function(envs) seen = envs[1].body.arguments end,
  })
  ready_each({ "src", "peer" })
  _test.calls_clear()
  local envelope = json.decode('{"type":"event","body":{"kind":"test.array","arguments":[]}}')
  ncp.invoke_from_plugin("src", json.encode(envelope))
  ncp.dispatch(_test.bus_log())
  assert_true(nefor.json.is_array(seen), "deep-copied [] retains JSON array identity")
end

local function test_pure_wrappers_share_and_cache_while_mutating_wrapper_isolated()
  reset()
  _test.set_plugins({ "src", "mutating", "pure-a", "pure-b" })
  local pure_a_kind
  local pure_b_kind
  ncp._test_set_transforms("mutating", {
    to_plugin = function(envs) envs[1].body.kind = "mutated" end,
  })
  ncp._test_set_transforms("pure-a", {
    to_plugin_readonly = true,
    to_plugin = function(envs) pure_a_kind = envs[1].body.kind end,
  })
  ncp._test_set_transforms("pure-b", {
    to_plugin_readonly = true,
    to_plugin = function(envs) pure_b_kind = envs[1].body.kind end,
  })
  ready_each({ "src", "mutating", "pure-a", "pure-b" })
  _test.calls_clear()
  drive_inbound("src", make_event({ kind = "original", nested = { values = { 1, 2, 3 } } }))
  assert_eq(pure_a_kind, "original", "mutating wrapper cannot alias pure wrapper body")
  assert_eq(pure_b_kind, "original", "all pure wrappers see the immutable logical value")
  local stats = ncp._test_stats()
  assert_eq(stats.deep_copy_roots, 1, "only the conservative mutating boundary clones")
end

local function test_default_broadcast_reuses_one_serialization()
  reset()
  _test.set_plugins({ "src", "a", "b", "c" })
  ready_each({ "src", "a", "b", "c" })
  _test.calls_clear()
  local before = ncp._test_stats()
  drive_inbound("src", make_event({ kind = "benchmark", payload = string.rep("x", 4096) }))
  local after = ncp._test_stats()
  assert_eq(after.deep_copy_roots - before.deep_copy_roots, 0,
    "identity broadcast performs no recursive body clones")
  assert_eq(after.encodes - before.encodes, 2,
    "one ingress bus encode plus one cached outbound encode")
  assert_eq(after.encode_cache_hits - before.encode_cache_hits, 2,
    "second and third default recipients reuse serialized output")
end

local function test_sizeable_broadcast_batch_work_counters()
  reset()
  _test.set_plugins({ "src", "a", "b", "c" })
  ready_each({ "src", "a", "b", "c" })
  _test.calls_clear()
  local before = ncp._test_stats()
  local payload = string.rep("0123456789abcdef", 256)
  for i = 1, 200 do
    drive_inbound("src", make_event({
      kind = "benchmark.batch",
      sequence = i,
      nested = { payload = payload, empty = json.decode("[]") },
    }))
  end
  local after = ncp._test_stats()
  assert_eq(after.deep_copy_roots - before.deep_copy_roots, 0,
    "200 sizeable identity broadcasts avoid the previous 600 copy roots")
  assert_eq(after.encodes - before.encodes, 400,
    "200 ingress encodes plus 200 cached outbound encodes replace 800 total encodes")
  assert_eq(after.encode_cache_hits - before.encode_cache_hits, 400,
    "two recipients reuse each of 200 serialized outbound envelopes")
end

local function test_delivery_failures_are_bounded_local_and_not_replayed()
  for _, delivered in ipairs({ 0, 1 }) do
    reset()
    _test.set_plugins({ "src", "peer" })
    ready_each({ "src", "peer" })
    local effects, attempts = 0, 0
    ncp._test_set_transforms("peer", { to_plugin = function(_envs)
      attempts = attempts + 1
      for _ = 1, delivered do effects = effects + 1 end
      error(string.rep("diagnostic", 1000))
    end })
    for i = 1, 2 do
      ncp.invoke_from_plugin("src", make_event({ kind = "tool.invoke", id = "firing-" .. i, chat_id = string.rep("x", 513) }))
    end
    _test.calls_clear()
    ncp.dispatch(_test.bus_log())
    local failures = 0
    for _, call in ipairs(_test.calls()) do
      local env = json.decode(call.payload)
      if env.body.kind == "ncp.delivery_failed" then
        failures = failures + 1
        assert_eq(env.body.peer, "peer")
        assert_eq(env.body.phase, "egress")
        assert_eq(env.body.extent, "unknown")
        assert_eq(env.body.correlations[1].id, "firing-1")
        assert_eq(env.body.correlations[1].chat_id, nil, "oversized identities are omitted, never truncated")
        assert_true(#env.body.message <= 512)
      end
    end
    assert_eq(failures, 1)
    ncp.dispatch(_test.bus_log())
    ncp.dispatch(_test.bus_log())
    assert_eq(attempts, 1, "failure observation never re-enters broken egress")
    assert_eq(effects, delivered, "partial effect is never replayed")
  end
  reset()
  _test.set_plugins({ "src", "peer" })
  ready_each({ "src", "peer" })
  local deliver = nefor.engine.deliver
  nefor.engine.deliver = function() error("writer disconnected") end
  _test.calls_clear()
  drive_inbound("src", make_event({ kind = "tool.invoke", id = "not-enqueued" }))
  nefor.engine.deliver = deliver
  local found = false
  for _, call in ipairs(_test.calls()) do
    local body = json.decode(call.payload).body
    if body.kind == "ncp.delivery_failed" then
      found = true
      assert_eq(body.extent, "none")
      assert_eq(body.correlations[1].id, "not-enqueued")
    end
  end
  assert_true(found, "ordinary enqueue rejection is observed")
end

local function test_typed_admission_failures_are_not_enqueue_failures()
  local deliver, classify = nefor.engine.deliver, nefor.engine.error_kind
  for _, kind in ipairs({ "frame_too_large", "invalid_framing", "writer_closed", "unavailable" }) do
    reset()
    _test.set_plugins({ "src", "peer" })
    ready_each({ "src", "peer" })
    nefor.engine.deliver = function() error("opaque typed rejection") end
    nefor.engine.error_kind = function() return kind end
    _test.calls_clear()
    drive_inbound("src", make_event({ kind = "tool.invoke", id = "rejected" }))
    local found = false
    for _, call in ipairs(_test.calls()) do
      local body = json.decode(call.payload).body
      if body.kind == "ncp.delivery_failed" then
        found = true
        assert_eq(body.error_kind, kind)
        assert_eq(body.phase, (kind == "frame_too_large" or kind == "invalid_framing")
          and "admission" or "enqueue")
        assert_eq(body.extent, "none")
        assert_eq(body.correlations[1].id, "rejected")
      end
    end
    assert_true(found)
    nefor.engine.deliver, nefor.engine.error_kind = deliver, classify
  end
end

local function test_chat_bridge_lifecycle_provenance()
  for _, attaching in ipairs({ false, true }) do
    reset()
    local peer = "nefor-tui"
    local bridge = require("libs.compositors.chat_bridge").spawn_spec({ "mock-tui" })
    ncp._test_set_transforms(peer, bridge)
    _test.set_plugins({ peer, "native" })
    ready("native")
    if not attaching then ready(peer) end
    _test.calls_clear()
    local log = _test.bus_log()
    local function row(kind, label, opts)
      opts = opts or {}
      local body = { kind = kind, label = label }
      if not opts.plain then
        body.session_id, body.producer_id, body.request_id, body.resume_id = "s", "p", "q", "r"
      end
      if opts.fields then opts.fields(body) end
      local payload = json.encode { type = "event", from = opts.from or "sessions", body = body,
        replay_frame = "end", session_control = kind, original_broadcast_step = true }
      if opts.native then
        ncp.invoke_from_plugin("native", payload)
      else
        log[#log + 1] = { origin = opts.origin or "step", target = opts.target,
          historical = opts.historical, payload = payload }
      end
    end
    local function progress(body) body.replayed, body.total = 3, 10 end
    local function acquisition(body)
      body.operation, body.message, body.before_activation, body.resume_id = "resume", "unavailable", true, nil
    end
    row("sessions.session_start", "opening", { fields = function(b) b.from_resume = true end })
    row("sessions.resume_loading", "loading")
    row("sessions.replay.end", "unordered-end")
    row("sessions.replay.start", "targeted-start", { target = peer })
    row("sessions.replay.start", "foreign-start", { from = "foreign" })
    row("sessions.replay.start", "wrong-request-start", { fields = function(b) b.request_id = "other" end })
    row("sessions.replay.progress", "targeted-progress", { target = peer, fields = progress })
    row("sessions.replay.progress", "engine-progress", { origin = "engine", fields = progress })
    row("sessions.replay.progress", "imported-progress", { historical = true, fields = progress })
    row("sessions.resume_done", "targeted-done", { target = peer })
    row("sessions.replay.start", "chunk-start")
    row("sessions.replay.start", "nested-lookalike")
    row("sessions.replay.end", "wrong-producer-end", { fields = function(b) b.producer_id = "old" end })
    row("sessions.replay.progress", "stored-progress", { fields = progress })
    row("sessions.transition_failed", "stored-failure", { fields = acquisition })
    row("sessions.resume_done", "stored-done")
    row("conversation.fact.recorded", "history", { plain = true, from = "conversation-manager" })
    row("sessions.replay.end", "chunk-end")
    row("sessions.replay.progress", "progress", { fields = progress })
    row("sessions.transition_failed", "failure", { fields = acquisition })
    row("sessions.transition_failed", "wrong-authority-failure", { from = "foreign", fields = acquisition })
    row("sessions.transition_failed", "targeted-failure", { target = peer, fields = acquisition })
    row("sessions.resume_done", "done")
    row("agentic_loop.ready", "ready", { plain = true, from = "agentic_loop", target = peer })
    row("chat.popup", "popup", { plain = true, from = "startup", target = peer })

    local wire = {}
    nefor.engine.deliver_batch = function(name, payloads)
      assert_eq(name, peer)
      wire[#wire + 1] = payloads
    end
    ncp.dispatch(log, function() return true end)
    if attaching then ncp.invoke_from_plugin(peer, make_ready("0.1")) end
    assert_eq(#wire, 1, "one protected batch")
    local labels = {}
    for i, payload in ipairs(wire[1]) do
      local env = json.decode(payload)
      assert_eq(env.replay_frame, nil)
      assert_eq(env.session_control, nil)
      assert_eq(env.original_broadcast_step, nil)
      assert_eq(env.replay, nil)
      labels[i] = env.body.label
    end
    assert_eq(table.concat(labels, ","), "opening,loading,chunk-start,history,chunk-end,progress,failure,done,ready,popup",
      attaching and "attachment order/admission" or "live order/admission")
    local normal = 0
    for _, call in ipairs(_test.calls()) do
      if call.target == peer then normal = normal + 1 end
    end
    assert_eq(normal, attaching and 1 or 0, "nothing leaks through normal delivery")

    _test.calls_clear()
    for _, kind in ipairs({ "sessions.resume_loading", "sessions.replay.progress", "sessions.transition_failed" }) do
      row(kind, "native-republish", { native = true,
        fields = kind == "sessions.transition_failed" and acquisition or progress })
    end
    local calls = _test.calls()
    assert_eq(#calls, 3, "native lookalikes rejected before republish")
    for _, call in ipairs(calls) do
      local err = json.decode(call.payload)
      assert_eq(err.type, "system")
      assert_eq(err.body.code, "reserved_session_control")
    end
    nefor.engine.deliver_batch = nil
  end
end

local function test_transport_sender_cannot_be_impersonated()
  reset()
  _test.set_plugins({ "mag", "tool-gate", "other" })
  ready_each({ "mag", "tool-gate", "other" })
  _test.calls_clear()
  for _, name in ipairs({ "mag", "tool-gate" }) do
    ncp.invoke_from_plugin("other", json.encode {
      type = "event", from = name, body = { kind = "test.event" },
    })
  end
  local calls = _test.calls()
  assert_eq(#calls, 2)
  for _, call in ipairs(calls) do
    assert_eq(call.target, "other")
    assert_eq(json.decode(call.payload).body.code, "invalid_sender")
  end
end

local function test_workflow_control_is_local_to_composition()
  reset()
  _test.set_plugins({ "publisher" })
  ready_each({ "publisher" })
  for _, kind in ipairs({ "mag.execute", "mag.apply", "tool.prepared", "tool.result", "ordinary" }) do
    _test.calls_clear()
    ncp.invoke_from_plugin("publisher", json.encode {
      type = "event", from = "lead-workflow", body = { kind = kind },
    })
    local calls = _test.calls()
    assert_eq(#calls, 1)
    local env = json.decode(calls[1].payload)
    if kind == "ordinary" then
      assert_eq(env.from, "lead-workflow")
      assert_eq(env.body.kind, kind)
    else
      assert_eq(env.body.code, "reserved_workflow_control")
    end
  end
end

local function test_gate_invocation_is_bound_to_call_and_session()
  local emitter = require("libs.chat-emitter")
  local body = {
    id = "gate-1", caller_id = "scope/cap-1", from = "worker", approval_policy = "Default",
    invocation = {
      session_id = "session", run_id = "parent", run_scope = "scope", actor_id = "worker",
      capability_id = "scope/cap-1", principal = "subagent", creator_policy = "ReadOnly",
    },
  }
  local accepted = assert(emitter.validate_gate_invocation(body, "session"))
  assert_eq(accepted.creator_policy, "ReadOnly")
  assert_eq(accepted.run_id, "parent")
  assert_eq(emitter.validate_gate_invocation(body, "stale"), nil)
  body.caller_id = "scope/cap-2"
  assert_eq(emitter.validate_gate_invocation(body, "session"), nil)
end

local function test_reserves_flush_completion_before_plugin_republish()
  local protocol = require("nefor.session_protocol")
  for _, peer in ipairs({ "native", "nefor-tui" }) do
    reset()
    if peer == "nefor-tui" then
      ncp._test_set_transforms(peer, require("libs.compositors.chat_bridge").spawn_spec({ "mock-tui" }))
    end
    _test.set_plugins({ peer })
    ready(peer)
    _test.calls_clear()
    local completion = protocol.flush_done { session_id = "s", producer_id = "p", request_id = "q" }
    local function wire(from, body)
      return json.encode { type = "event", from = from, body = body }
    end
    ncp.invoke_from_plugin_batch(peer, {
      wire("sessions", completion),
      wire(false, completion),
      wire(nil, completion),
      wire("unrelated", completion),
      wire("sessions", protocol.flush_done {}),
    })
    local calls = _test.calls()
    assert_eq(#calls, 5)
    for _, call in ipairs(calls) do
      local err = json.decode(call.payload)
      assert_eq(call.target, peer)
      assert_eq(err.type, "system")
      assert_eq(err.body.code, "reserved_session_control")
    end
    assert_eq(#_test.bus_log(), 0, "no plugin completion may become a bus step")

    ncp.invoke_from_plugin_batch(peer, {
      wire(nil, protocol.flush_requested { request_id = "q" }),
    })
    local log = _test.bus_log()
    assert_eq(#log, 1, "normal flush requests still republish")
    local request = json.decode(log[1].payload)
    assert_eq(request.from, peer)
    assert_eq(request.body.kind, protocol.flush_requested.kind)
    assert_eq(request.body.request_id, "q")
  end
end

local function test_route_can_observe_original_log_positions()
  local peer = "nefor-tui"
  local payload = make_event({ kind = "test.same" })
  local log = {
    { origin = "step", payload = payload, historical = true },
    { origin = "step", payload = payload },
    { origin = "step", payload = "not JSON" },
    { origin = "step", payload = payload, target = "other" },
    { origin = "step", payload = payload, target = peer },
  }
  for _, attaching in ipairs({ false, true }) do
    local legacy_wire
    for _, indexed in ipairs({ false, true }) do
      reset()
      _test.set_plugins({ peer })
      if not attaching then ready(peer) end
      _test.calls_clear()
      local positions, offered = {}, 0
      ncp.dispatch(log, function(...)
        local env, target, origin, index = ...
        assert_eq(select("#", ...), indexed and 4 or 3)
        assert_eq(target, peer)
        assert_eq(origin, attaching and "attach" or "step")
        assert_eq(env.body.kind, "test.same")
        assert_eq(env.index, nil)
        offered = offered + 1
        if indexed then positions[#positions + 1] = index end
        return true
      end, indexed)
      if attaching then ncp.invoke_from_plugin(peer, make_ready("0.1")) end
      -- Live routing sees the foreign target before default delivery filters
      -- it; late attachment filters it before consulting the route.
      assert_eq(offered, attaching and 2 or 3)
      if indexed then assert_eq(table.concat(positions, ","), attaching and "2,5" or "2,4,5") end
      local wire = {}
      for _, call in ipairs(_test.calls()) do
        local env = json.decode(call.payload)
        if call.target == peer and env.type == "event" then
          assert_eq(env.index, nil)
          wire[#wire + 1] = call.payload
        end
      end
      assert_eq(#wire, 2)
      if indexed then
        for i, line in ipairs(wire) do assert_eq(line, legacy_wire[i]) end
      else
        legacy_wire = wire
      end
    end
  end
end

local function test_fold_at_each_original_egress_position()
  for _, attaching in ipairs({ false, true }) do
    reset()
    local folded, seen, ordinary = {}, {}, {}
    local peer = "ordered"
    local plugins, spawned = nefor.plugins, false
    nefor.plugins = { spawn = function(spec)
      assert_eq(spec.name, peer)
      assert_eq(spec.fold_before_egress, nil, "local fold configuration stays in NCP")
      spawned = true
    end }
    ncp.spawn { name = peer, command = { "unused" },
      fold_before_egress = function(entry)
        local body = json.decode(entry.payload).body
        if body.kind == "unit.fact" then
          folded[#folded + 1] = (entry.historical and "saved:" or "") .. body.label
        end
      end,
      to_plugin = function(envs)
        assert_eq(#envs, 1, "only the opting-in callback takes ordered singletons")
        seen[#seen + 1] = envs[1].body.label .. ":" .. table.concat(folded, ",")
      end,
    }
    nefor.plugins = plugins
    assert_true(spawned)
    ncp._test_set_transforms("ordinary", { to_plugin = function(envs) ordinary[#ordinary + 1] = #envs end })
    _test.set_plugins({ peer, "ordinary" })
    ready("ordinary")
    if not attaching then ready(peer) end
    local log = _test.bus_log()
    local function row(kind, label, old, target)
      log[#log + 1] = { origin = "step", historical = old, target = target,
        payload = json.encode { type = "event", from = "driver", body = { kind = kind, label = label } } }
    end
    local function route(env, _, _phase) return env.body.kind == "unit.invoke" end
    row("unit.fact", "A", true)
    row("unit.invoke", "must-not-deliver", true)
    row("unit.fact", "B")
    row("unit.fact", "foreign-target", nil, "private-peer")
    row("unit.invoke", "first")
    row("unit.fact", "C")
    row("unit.invoke", "second")
    row("unit.fact", "not-yet-visible")
    ncp.dispatch(log, route)
    if attaching then
      assert_eq(#seen, 0, "no work before ready")
      ncp.invoke_from_plugin(peer, make_ready("0.1"))
    end
    assert_eq(table.concat(seen, ";"), "first:saved:A,B;second:saved:A,B,C")
    assert_eq(#ordinary, 1)
    assert_eq(ordinary[1], 2, "ordinary peer is still batched")
    ncp.dispatch(log, route)
    assert_eq(#seen, 2, "same log does not refire callbacks")
    row("unit.invoke", "third")
    ncp.dispatch(log, route)
    assert_eq(seen[3], "third:saved:A,B,C,not-yet-visible")
  end
end

local function test_rejected_spawn_leaves_original_peer_and_cursor()
  reset()
  local actor = require("core.actor")
  actor._reset()
  local names, fold, sent, subscriptions = {}, {}, {}, 0
  local plugins, bus = nefor.plugins, nefor.bus
  nefor.plugins = { spawn = function(spec)
    assert(not names[spec.name], "duplicate native peer")
    names[spec.name] = true
  end }
  nefor.bus = { on_event = function() subscriptions = subscriptions + 1 end }
  actor.install()
  local function spawn(name, wrapper)
    actor.spawn { name = name, command = { "unused" }, receive_msg = function() end,
      fold_before_egress = wrapper and function(entry) fold[#fold + 1] = entry.payload end or nil,
      to_plugin = wrapper and function(envs) sent[#sent + 1] = envs[1].body.label end or nil }
  end
  spawn("stock", false)
  spawn("p", true)
  _test.set_plugins({ "p" })
  ready("p")
  local log = _test.bus_log()
  local function request(label)
    log[#log + 1] = { origin = "step", payload = make_event({ kind = "unit.invoke", label = label }) }
    ncp.dispatch(log, function(env) return env.body.kind == "unit.invoke" end)
  end
  request("first")
  local before = #fold
  for _, name in ipairs({ "stock", "p" }) do
    local ok, err = pcall(spawn, name, true)
    assert_eq(ok, false)
    assert_true(tostring(err):find("duplicate native peer", 1, true) ~= nil)
  end
  assert_eq(#actor.actors, 2)
  assert_eq(subscriptions, 2)
  request("next")
  assert_eq(#fold, before + 1, "rejected duplicate must not rebuild the original fold")
  assert_eq(table.concat(sent, ","), "first,next")
  actor._reset()
  nefor.plugins, nefor.bus = plugins, bus
end

local function test_positioned_middle_callback_failure_is_scoped()
  reset()
  local peer, seen, effects, folded = "ordered", {}, {}, 0
  ncp._test_set_transforms(peer, {
    fold_hwm = 0,
    fold_before_egress = function() folded = folded + 1 end,
    to_plugin = function(envs)
      local id = envs[1].body.request_id
      seen[#seen + 1] = id
      effects[#effects + 1] = id .. ":" .. folded
      if id == "middle" then error("after possible physical effect") end
    end,
  })
  _test.set_plugins({ peer })
  ready(peer)
  _test.calls_clear()
  local log = _test.bus_log()
  local before = 0
  for _, entry in ipairs(log) do if entry.origin == "step" and entry.target == nil then before = before + 1 end end
  for _, id in ipairs({ "first", "middle", "last" }) do
    log[#log + 1] = { origin = "step", payload = make_event({ kind = "unit.invoke", request_id = id }) }
  end
  local function route(env) return env.body.kind == "unit.invoke" end
  ncp.dispatch(log, route)
  ncp.dispatch(log, route)
  assert_eq(table.concat(seen, ","), "first,middle,last")
  assert_eq(#effects, 3, "do not repeat earlier physical work")
  assert_eq(effects[3], "last:" .. (before + 3))
  local failures = 0
  for _, call in ipairs(_test.calls()) do
    local body = json.decode(call.payload).body
    if body.kind == "ncp.delivery_failed" then
      failures = failures + 1
      assert_eq(body.positioned_callback, true)
      assert_eq(body.count, 1)
      assert_eq(body.extent, "unknown")
      assert_eq(body.correlations[1].request_id, "middle")
    end
  end
  assert_eq(failures, 1)
end

local tests = {
  { name = "positioned_middle_callback_failure_is_scoped", fn = test_positioned_middle_callback_failure_is_scoped },
  { name = "rejected_spawn_leaves_original_peer_and_cursor", fn = test_rejected_spawn_leaves_original_peer_and_cursor },
  { name = "fold_at_each_original_egress_position", fn = test_fold_at_each_original_egress_position },
  { name = "route_can_observe_original_log_positions", fn = test_route_can_observe_original_log_positions },
  { name = "workflow_control_is_local_to_composition", fn = test_workflow_control_is_local_to_composition },
  { name = "gate_invocation_is_bound_to_call_and_session", fn = test_gate_invocation_is_bound_to_call_and_session },
  { name = "transport_sender_cannot_be_impersonated", fn = test_transport_sender_cannot_be_impersonated },
  { name = "reserves_flush_completion_before_plugin_republish", fn = test_reserves_flush_completion_before_plugin_republish },
  { name = "chat_bridge_lifecycle_provenance", fn = test_chat_bridge_lifecycle_provenance },
  { name = "providerless_effort_follows_current_provider_without_mutating_broadcast", fn = test_providerless_effort_follows_current_provider_without_mutating_broadcast },
  { name = "typed_admission_failures_are_not_enqueue_failures", fn = test_typed_admission_failures_are_not_enqueue_failures },
  { name = "delivery_failures_are_bounded_local_and_not_replayed", fn = test_delivery_failures_are_bounded_local_and_not_replayed },
  { name = "ready_triggers_ready_ok_reply", fn = test_ready_triggers_ready_ok_reply },
  { name = "ready_with_wrong_version_triggers_error", fn = test_ready_with_wrong_version_triggers_error },
  { name = "malformed_ready_body_triggers_error", fn = test_malformed_ready_body_triggers_error },
  { name = "event_from_ready_plugin_broadcasts_to_others", fn = test_event_from_ready_plugin_broadcasts_to_others },
  { name = "event_from_ready_plugin_excludes_sender", fn = test_event_from_ready_plugin_excludes_sender },
  { name = "event_from_non_ready_plugin_is_errored", fn = test_event_from_non_ready_plugin_is_errored },
  { name = "malformed_json_triggers_error", fn = test_malformed_json_triggers_error },
  { name = "second_ready_from_same_plugin_errors", fn = test_second_ready_from_same_plugin_errors },
  { name = "late_attacher_receives_prior_events_in_order", fn = test_late_attacher_receives_prior_events_in_order },
  { name = "late_attacher_preserves_replay_flags_from_prior_log", fn = test_late_attacher_preserves_replay_flags_from_prior_log },
  { name = "from_plugin_callback_can_transform_kind", fn = test_from_plugin_callback_can_transform_kind },
  { name = "from_plugin_callback_can_drop", fn = test_from_plugin_callback_can_drop },
  { name = "to_plugin_callback_per_target_only", fn = test_to_plugin_callback_per_target_only },
  { name = "to_plugin_callback_can_drop", fn = test_to_plugin_callback_can_drop },
  { name = "from_plugin_callback_error_emits_transform_error", fn = test_from_plugin_callback_error_emits_transform_error },
  { name = "replayed_events_pass_through_from_plugin_callback", fn = test_replayed_events_pass_through_from_plugin_callback },
  { name = "kind_prefix_targets_named_peer_only", fn = test_kind_prefix_targets_named_peer_only },
  { name = "kind_prefix_self_announces_to_all_peers", fn = test_kind_prefix_self_announces_to_all_peers },
  { name = "openai_adapter_static_token_injects_auth_set_on_ready", fn = test_openai_adapter_static_token_injects_auth_set_on_ready },
  { name = "openai_adapter_no_static_token_skips_injection", fn = test_openai_adapter_no_static_token_skips_injection },
  { name = "openai_followup_history_json_encodes_canonical_tool_arguments", fn = test_openai_followup_history_json_encodes_canonical_tool_arguments },
  { name = "spawn_rejects_env_field_with_hint", fn = test_spawn_rejects_env_field_with_hint },
  { name = "spawn_rejects_args_field_with_hint", fn = test_spawn_rejects_args_field_with_hint },
  { name = "spawn_rejects_cwd_field_with_hint", fn = test_spawn_rejects_cwd_field_with_hint },
  { name = "spawn_rejects_unknown_field", fn = test_spawn_rejects_unknown_field },
  { name = "spawn_accepts_readonly_capability_without_leaking_it", fn = test_spawn_accepts_readonly_capability_without_leaking_it },
  { name = "spawn_rejects_non_boolean_readonly_capability", fn = test_spawn_rejects_non_boolean_readonly_capability },
  { name = "spawn_accepts_the_four_valid_fields_without_error", fn = test_spawn_accepts_the_four_valid_fields_without_error },
  { name = "tool_permission_response_approve_round_trips_to_gate", fn = test_tool_permission_response_approve_round_trips_to_gate },
  { name = "tool_permission_response_deny_round_trips_to_gate", fn = test_tool_permission_response_deny_round_trips_to_gate },
  { name = "tool_permission_response_dropped_during_replay", fn = test_tool_permission_response_dropped_during_replay },
  { name = "replay_frame_suppresses_replayed_tool_invoke_in_same_batch", fn = test_replay_frame_suppresses_replayed_tool_invoke_in_same_batch },
  { name = "replay_frame_does_not_starve_nefor_tui", fn = test_replay_frame_does_not_starve_nefor_tui },
  { name = "to_plugin_receives_full_batch_in_one_call", fn = test_to_plugin_receives_full_batch_in_one_call },
  { name = "dispatch_copy_preserves_empty_json_array_identity", fn = test_dispatch_copy_preserves_empty_json_array_identity },
  { name = "pure_wrappers_share_and_cache_while_mutating_wrapper_isolated", fn = test_pure_wrappers_share_and_cache_while_mutating_wrapper_isolated },
  { name = "default_broadcast_reuses_one_serialization", fn = test_default_broadcast_reuses_one_serialization },
  { name = "sizeable_broadcast_batch_work_counters", fn = test_sizeable_broadcast_batch_work_counters },
}

for _, t in ipairs(tests) do
  local ok, err = pcall(t.fn)
  if not ok then
    error("test '" .. t.name .. "' FAILED:\n" .. tostring(err), 0)
  end
end
