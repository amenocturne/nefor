-- Mirror the native bus: ordered append, one cursor per subscriber, and
-- callbacks for emitted entries run on the next pass.
local log, subscribers, draining = {}, {}, false
nefor.bus = { on_event = function(pattern, receive)
  assert(pattern == "*")
  subscribers[#subscribers + 1] = { receive = receive, next = 1 }
end }
local function publish(payload)
  log[#log + 1] = { payload = payload, origin = "step" }
  if draining then return end
  draining = true
  local i = 1
  while i <= #log do
    for _, sub in ipairs(subscribers) do
      if i == sub.next then sub.next = i + 1; sub.receive(log[i]) end
    end
    i = i + 1
  end
  draining = false
end
nefor.engine = {
  now = function() return "now" end,
  send = publish,
  try_send = function(payload) publish(payload); return true end,
}

local runtime = require("core.actor")
local actor = require("nefor.actor")
local replay = require("libs.sessions.replay")
local session = require("nefor.session_protocol")
local emit = require("core.envelope").emit
local message_type = require("nefor.message_type")
local input = message_type.new("fixture.input")
local own = message_type.new("fixture.own")
local trace = {}
local function record(text) trace[#trace + 1] = text end
local init_error = { code = "invalid_setting", message = "missing setting",
  cause = { code = "fixture_cause", message = "configured failure" } }
local function noop() end
local duplicate, definition_err = actor.define {
  name = "duplicate", init = noop,
  receive = { [input] = noop, [message_type.new(input.kind)] = noop },
}
assert(duplicate == nil and definition_err.code == "actor_definition_invalid")
assert(definition_err.message == "actor.define: duplicate message kind fixture.input")
local missing_receive, missing_err = actor.define { name = "missing receive", init = noop }
assert(missing_receive == nil and missing_err.code == "actor_definition_invalid")

local definition, define_err = actor.define {
  name = "fixture",
  init = function(options)
    if options.fail then return nil, init_error end
    return { label = options.label, count = 0, history = replay.reader() }
  end,
  receive = {
    [input] = function(state, body, entry)
      state.count = state.count + 1
      record(state.label .. state.count)
      if body.fail and state.label == "a" then error("fixture failure", 0) end
      -- The effect guard remains explicit; replay still updates actor state.
      if not state.history(entry, require("core.event").decode(entry).decoded) and state.label == "a" then emit(nil, own {}) end
    end,
    [own] = function(state) record(state.label .. ":self") end,
  },
  any = function(state, body, kind, entry)
    assert(body.kind == kind)
    if kind == session.session_start.kind or kind == session.replay_start.kind or kind == session.replay_end.kind then
      state.history(entry, require("core.event").decode(entry).decoded)
      return
    end
    record(state.label .. ":" .. kind)
    if kind == "actor.handler_failed" then
      assert(body.actor == "fixture" and body.message == "fixture failure")
    end
  end,
}

assert(definition and define_err == nil)
runtime.install()
local err = actor.start { { definition, { fail = true } }, { definition, { label = "unreached" } } }
assert(err == init_error)
assert(#runtime.actors == 0)
local no_observer = actor.define {
  name = "no observer", init = function() return false end, receive = {},
}
assert(actor.start {
  { definition, { label = "a" } },
  { definition, { label = "b" } },
  { no_observer, {} },
} == nil)
assert(#runtime.actors == 3)

local function expect(...)
  local expected = table.concat({ ... }, ",")
  local actual = table.concat(trace, ",")
  assert(actual == expected, actual .. " ~= " .. expected)
  trace = {}
end

publish("not JSON")
emit(nil, message_type.new("fixture.unmatched") {})
expect("a:fixture.unmatched", "b:fixture.unmatched")
emit(nil, input {})
expect("a1", "a:fixture.input", "b1", "b:fixture.input",
  "a:self", "a:fixture.own", "b:self", "b:fixture.own")
local emit_as = require("core.envelope").emit_as
emit_as("sessions", nil, session.session_start { session_id = "s", producer_id = "p", resume_id = "r", from_resume = true })
emit_as("sessions", nil, session.replay_start { session_id = "s", producer_id = "p", resume_id = "r", count = 2 })
emit(nil, input {})
emit(nil, input {})
emit_as("sessions", nil, session.replay_end { session_id = "s", producer_id = "p", resume_id = "r" })
expect("a2", "a:fixture.input", "b2", "b:fixture.input",
  "a3", "a:fixture.input", "b3", "b:fixture.input")
emit(nil, input { fail = true })
expect("a4", "b4", "b:fixture.input", "a:actor.handler_failed", "b:actor.handler_failed")
emit(nil, input {})
expect("a5", "a:fixture.input", "b5", "b:fixture.input",
  "a:self", "a:fixture.own", "b:self", "b:fixture.own")
