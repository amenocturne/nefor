local sent = {}
nefor.engine = {
  now = function() return 0 end,
  send = function(payload, target)
    sent[#sent + 1] = { payload = nefor.json.decode(payload), target = target }
  end,
}

local function noop() end
local function hook(stopping)
  local stops = {}
  local on_observation = dofile(root .. "/examples/nefor-agent/runtime/process-loss.lua") {
    basic_tools = { dependency_lost = noop },
    actions = { on_process_observation = noop },
    lead_workflow = { on_process_observation = noop },
    providers = {},
    instructions = function() return nil end,
    cli_process_exit = function() return nil end,
    file_source = "file-source", tool_gate = "tool-gate",
    shutdown = {
      stopping = function() return stopping end,
      exited = noop,
      stop = function(status) stops[#stops + 1] = status end,
    },
  }
  return on_observation, stops
end

local function popups()
  local rows = {}
  for _, row in ipairs(sent) do
    if row.payload.body.kind == "chat.popup" then rows[#rows + 1] = row.payload end
  end
  return rows
end

do
  local on_observation, stops = hook(false)
  on_observation { kind = "exit", peer = "basic-tools", outcome = { kind = "exit_code", code = 3 } }
  local rows = popups()
  assert(#rows == 1, "an unexpected exit publishes one popup")
  assert(rows[1].from == "example-agent", "the frontend accepts popups from example-agent")
  assert(rows[1].body.level == "error" and rows[1].body.title == "plugin stopped")
  assert(rows[1].body.message == "basic-tools stopped (3)", rows[1].body.message)
  assert(stops[1] == 1, "the session still stops")
end

do
  sent = {}
  local on_observation = hook(true)
  on_observation { kind = "exit", peer = "basic-tools", outcome = { kind = "clean_exit" } }
  assert(#popups() == 0, "a plugin exiting during shutdown shows no popup")
end
