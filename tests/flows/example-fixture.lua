-- Change only the staged flow example at its explicit fixture hook. Real actor
-- registration, provider replies, and frontend reduction still run normally.
local function find_actor(actors, name)
  for i, spec in ipairs(actors) do
    if spec.name == name then return i, spec end
  end
  error("flow fixture cannot find actor: " .. name, 0)
end

local function gate_first(actors)
  local index, gate = find_actor(actors, "tool-gate")
  table.remove(actors, index)
  table.insert(actors, 1, gate)
end

-- The mock provider lowers requests with the ChatGPT translator, which
-- supports compaction.
local function compaction_translator()
  local provider = require("libs.compositors.provider")
  local spawn_spec = provider.spawn_spec
  provider.spawn_spec = function(name, command, options)
    if name == "mock-plugin" then
      options.translator = require("chatgpt-provider").translator
      options.tool_gate = "tool-gate"
    end
    return spawn_spec(name, command, options)
  end
end

-- Leave out the mock provider's selection callback.
local function drop_provider_selection()
  local provider = require("libs.compositors.provider")
  local spawn_spec = provider.spawn_spec
  provider.spawn_spec = function(name, command, options)
    if name == "mock-plugin" then options.selected_provider = nil end
    return spawn_spec(name, command, options)
  end
end

local cancel_hooks = {
  ["F-busy-and-cancel/await"] = true,
  ["F-busy-and-cancel/approval"] = true,
}

return function(phase, value)
  local id = os.getenv("NEFOR_FLOW_ID")
  local dir = assert(os.getenv("NEFOR_FLOW_DIR"))
  if phase == "package-checkouts" then
    -- Install da from the flow's local directory, not its pinned release.
    value.da = assert(os.getenv("NEFOR_FLOW_LOCAL_DA"))
  elseif phase == "composition-start" then
    if id == "F-busy-and-cancel/automatic-compaction" then compaction_translator() end
    if os.getenv("NEFOR_FLOW_DROP_PROVIDER_SELECTION") == "1" then drop_provider_selection() end
    if cancel_hooks[id] then dofile(dir .. "/cancel-hook.lua") end
  elseif phase == "actor-start" then
    if id == "F-busy-and-cancel/in-flight-tool" then
      local _, basic = find_actor(value, "basic-tools")
      dofile(dir .. "/cancel-hook.lua")(basic)
    end
    if id == "F-sessions/private-file-only" and os.getenv("NEFOR_FLOW_REOPEN") == "1" then
      dispatch = dofile(dir .. "/selection-engine.lua")(dispatch)
    end
    if os.getenv("NEFOR_FLOW_GATE_FIRST") == "1" then gate_first(value) end
  elseif phase == "chat-update" then
    if id == "F-sessions/absent-effort" then
      return dofile(dir .. "/observe.lua")(value)
    elseif id == "F-sessions/private-file-only" and os.getenv("NEFOR_FLOW_REOPEN") == "1" then
      return dofile(dir .. "/selection-tui.lua")(value)
    elseif id == "F-sessions/terminal-mag" then
      local _, observe_message = dofile(dir .. "/observe.lua")
      return function(message, ...)
        observe_message(message)
        return value(message, ...)
      end
    end
  elseif phase == "chat-view" then
    if id == "F-sessions/private-file-only" or id == "F-sessions/terminal-mag" then
      local observe = dofile(dir .. "/observe.lua")
      return function(state, ...)
        observe(state)
        return value(state, ...)
      end
    end
  end
  return value
end
