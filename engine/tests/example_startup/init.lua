-- Exercise the shipped init and checkout loader without downloading packages.
-- The scratch config uses the shared test wrapper for running-session fixtures.
local root = assert(os.getenv("NEFOR_DEV_DIR"))
local fixture = assert(os.getenv("NEFOR_STARTUP_FIXTURE"))
NEFOR_CONFIG_DIR = assert(os.getenv("NEFOR_STARTUP_EXAMPLE"))
local read = dofile
function dofile(path)
  local value = read(path)
  if path == NEFOR_CONFIG_DIR .. "/config/packages.lua" then
    local specs = value
    value = function(checkouts)
      checkouts.da = assert(os.getenv("CARGO_TARGET_DIR"))
      return specs(checkouts)
    end
  end
  return value
end
if fixture == "shared-model-default" then
  package.preload["libs.agentic-loop"] = function()
    return { new = function(options)
      assert(options.model == "fixture-stock-model", options.model)
      print("fixture: engine selected authored stock model")
      nefor.engine.exit(0); error("fixture stopped the config", 0)
    end }
  end
end
if fixture == "provider-retry" then
  -- Every live provider is enabled; the example's OpenAI-compatible
  -- providers share one retry policy, which each command encodes once.
  local getenv = os.getenv
  os.getenv = function(key)
    if key == "NEFOR_ENABLE_OPENROUTER" or key == "NEFOR_ENABLE_OLLAMA"
      or key == "NEFOR_ENABLE_CHATGPT" then return "1" end
    return getenv(key)
  end
  package.path = root .. "/lua/?.lua;" .. root .. "/lua/?/init.lua;" .. package.path
  local commands = {}
  package.preload["runtime.providers"] = function()
    local providers = dofile(NEFOR_CONFIG_DIR .. "/runtime/providers.lua")
    for _, kind in ipairs({ "openai", "chatgpt" }) do
      local build = providers.command[kind]
      providers.command[kind] = function(binary, p)
        local argv = build(binary, p)
        commands[#commands + 1] = { kind = kind, provider = p, argv = argv }
        return argv
      end
    end
    return providers
  end
  local frontend = {}
  package.loaded["frontend.startup"] = frontend
  frontend.prepare = function()
    local shared, seen = nil, 0
    for _, built in ipairs(commands) do
      local count = 0
      for i, value in ipairs(built.argv) do
        if value == "--retry-policy" then
          count = count + 1
          local policy = nefor.json.decode(built.argv[i + 1])
          assert(policy.max_attempts == 8 and policy.max_rounds == 6)
          assert(policy.backoff_multiplier == 2 and policy.initial_delay_ms == 500 and policy.max_delay_ms == 30000)
          assert(policy.round_cooldown_ms == 60000 and policy.jitter_bps == 1000)
          assert(policy.response_headers_timeout_ms == 120000)
        end
      end
      if built.kind == "openai" then
        seen = seen + 1
        assert(count == 1 and built.provider.transport_retry)
        if shared then assert(built.provider.transport_retry == shared) end
        shared = built.provider.transport_retry
      else
        assert(count == 0 and built.provider.transport_retry == nil)
      end
    end
    assert(seen == 2 and #commands == 3, "expected openrouter, ollama and chatgpt commands")
    print("fixture: provider commands share one retry policy")
    nefor.engine.exit(0); error("fixture stopped the config", 0)
  end
end
if fixture == "own-sessions-root" then
  package.path = root .. "/lua/?.lua;" .. root .. "/lua/?/init.lua;" .. package.path
  local frontend = {}
  package.loaded["frontend.startup"] = frontend
  local function listed(popup)
    assert(popup.variant == "session_picker")
    local ids = {}
    for i, row in ipairs(popup.sessions) do ids[i] = row.id end
    return "lists " .. table.concat(ids, ", ")
  end
  frontend.prepare = function(opts)
    local startup = opts.launch
    local chosen = startup.popup and "startup picker " .. listed(startup.popup)
      or "resumes " .. tostring(startup.session_id)
    local chat = require("frontend.terminal_chat").new(opts.settings, nil, { saved_sessions = opts.saved_sessions })
    local started = require("nefor.session_protocol").session_start { session_id = "open", producer_id = "journal" }
    started._event_source = "sessions"
    local state = chat.update(chat.initial_state, started)
    state = chat.update(state, { kind = "input.submit", value = "/resume", target_key = "input" }, true)
    print("fixture: " .. chosen .. "; /resume " .. listed(state.popup))
    nefor.engine.exit(0); error("fixture stopped the config", 0)
  end
end
if fixture == "missing-cli-resume" then
  nefor.bus.on_event("sessions.transition_failed", function(entry)
    io.stderr:write("fixture rejection: " .. entry.payload .. "\n")
  end)
  for _, kind in ipairs({ "chat.input.submit", "sessions.flush_request" }) do
    nefor.bus.on_event(kind, function() io.stderr:write("unexpected startup event: " .. kind .. "\n") end)
  end
end
return dofile(NEFOR_CONFIG_DIR .. "/init.lua")
