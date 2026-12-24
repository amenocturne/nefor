local readiness = require("libs.startup-readiness")

local function assert_eq(actual, expected, message)
  if actual ~= expected then
    error((message or "values differ") .. ": expected " .. tostring(expected)
      .. ", got " .. tostring(actual), 2)
  end
end

local tool_gate = "custom-gate"
local required_plugins = { "provider", "mag", tool_gate, "basic-tools", "chat-surface" }
local required_tools = { "read_file", "process.exec", "shell.script", "mag" }
local sources = {
  ["basic-tools"] = { "read_file", "process.exec", "shell.script" },
  ["lead-workflow"] = { "mag" },
}

-- Delayed and reordered announcements settle only after both liveness and the
-- complete replacement catalog have arrived.
do
  local ready = 0
  local barrier = readiness._new {
    required_plugins = required_plugins,
    required_tools = required_tools,
    tool_sources = sources,
    on_ready = function() ready = ready + 1 end,
  }
  barrier.observe({ kind = "tool.register", tools = {
    { name = "mag" }, { name = "shell.script" }, { name = "process.exec" }, { name = "read_file" },
  } })
  barrier.observe({ kind = "basic-tools.hello" })
  barrier.observe({ kind = tool_gate .. ".hello" })
  assert_eq(ready, 0, "catalog alone cannot release prompt")
  barrier.observe({ kind = "provider.hello" })
  barrier.observe({ kind = "mag.hello" })
  assert_eq(ready, 0, "backend readiness cannot release prompt before the TUI composition")
  barrier.observe({ kind = "tool.register", tools = {} }, true)
  barrier.observe({ kind = "chat.surface.ready" })
  assert_eq(ready, 1, "TUI composition readiness releases prompt")
  barrier.observe({ kind = "mag.hello" })
  assert_eq(ready, 1, "readiness fires once")
end

-- Model-selection acknowledgements, including restored/replayed ones, are not
-- process liveness. The selected provider must announce a current hello.
do
  local selected = "saved-provider"
  local ready = 0
  local barrier = readiness._new {
    required_plugins = { "mag" },
    required_provider = function() return selected end,
    required_tools = {},
    on_ready = function() ready = ready + 1 end,
  }
  barrier.observe({ kind = "chat.model.set_ack", provider = selected, model = "saved-model" })
  barrier.observe({ kind = selected .. ".hello" }, true)
  barrier.observe({ kind = "mag.hello" })
  assert_eq(ready, 0, "acknowledgements and replayed hellos cannot establish current readiness")
  barrier.observe({ kind = selected .. ".hello" })
  assert_eq(ready, 1, "current selected-provider hello establishes readiness")
end

-- Provider selection is sampled from the resumed conversation rather than
-- frozen to the composition default.
do
  local selected = "default-provider"
  local activated = false
  local barrier = readiness._new {
    required_plugins = {},
    required_provider = function() return selected end,
    required_tools = {},
    is_ready = function() return activated end,
  }
  barrier.observe({ kind = "default-provider.hello" })
  selected = "saved-provider"
  activated = true
  assert_eq(barrier.snapshot().ready, false, "saved provider replaces default readiness requirement")
  barrier.observe({ kind = "saved-provider.hello" })
  assert_eq(barrier.snapshot().ready, true, "saved provider current hello releases readiness")
end

-- A partial catalog is replaced atomically. Seeing required names spread over
-- separate advertisements must not manufacture a complete catalog.
do
  local barrier = readiness._new {
    required_plugins = {},
    required_tools = required_tools,
    tool_sources = sources,
  }
  barrier.observe({ kind = "tool.register", tools = { { name = "mag" } } })
  barrier.observe({ kind = "tool.register", tools = {
    { name = "read_file" }, { name = "process.exec" }, { name = "shell.script" },
  } })
  local state = barrier.snapshot()
  assert_eq(state.ready, false, "replacement catalog remains incomplete")
  assert_eq(table.concat(state.missing_tools, ","), "mag", "latest catalog owns readiness")
end

-- Once the wait has taken long, the config hears who is missing, and every change of it.
do
  local heard, ready = {}, 0
  local barrier = readiness._new {
    required_plugins = required_plugins,
    required_tools = required_tools,
    tool_sources = sources,
    on_waiting = function(names) heard[#heard + 1] = table.concat(names, ",") end,
    on_ready = function() ready = ready + 1 end,
  }
  barrier.observe({ kind = "provider.hello" })
  assert_eq(#heard, 0, "a short wait is not worth a word")
  barrier.give_notice()
  assert_eq(heard[1], "basic-tools,chat-surface,custom-gate,mag")
  barrier.observe({ kind = "chat.toast" })
  assert_eq(#heard, 1, "nothing changed")
  barrier.observe({ kind = "chat.surface.ready" })
  for _, name in ipairs({ "mag", tool_gate }) do barrier.observe({ kind = name .. ".hello" }) end
  assert_eq(heard[#heard], "basic-tools")
  barrier.observe({ kind = "tool.register", tools = {
    { name = "read_file" }, { name = "process.exec" }, { name = "shell.script" },
  } })
  barrier.forget("basic-tools")
  assert_eq(heard[#heard], "lead-workflow", "every program is there or gone, and a tool is missing")
  assert_eq(ready, 0)
  barrier.observe({ kind = "tool.register", tools = {
    { name = "read_file" }, { name = "process.exec" }, { name = "shell.script" }, { name = "mag" },
  } })
  assert_eq(heard[#heard], "", "the last word is that nobody is missing")
  assert_eq(ready, 1)
end

-- The CLI supplies the configured gate name. Test the bus adapter as well
-- as the barrier: only the gate's current broadcast contributes its catalog.
do
  local observe
  nefor.bus = { on_event = function(pattern, callback)
    assert_eq(pattern, "*")
    observe = callback
  end }
  local barrier = readiness.wait { tool_gate = tool_gate, required_tools = { "read_file" } }
  local function register(from, fields)
    local entry = fields or {}
    entry.origin = entry.origin or "step"
    entry.payload = nefor.json.encode({ type = "event", from = from,
      body = { kind = "tool.register", tools = { { name = "read_file" } } },
    })
    observe(entry)
  end
  register("another-source")
  assert_eq(barrier.snapshot().ready, false, "another source cannot supply the catalog")
  register(tool_gate, { target = "other-peer" })
  assert_eq(barrier.snapshot().ready, false, "a targeted registration is not the public catalog")
  register(tool_gate)
  assert_eq(barrier.snapshot().ready, true, "the configured gate's live broadcast supplies the catalog")
  nefor.bus = nil
end

print("startup_readiness_test: all assertions passed")
