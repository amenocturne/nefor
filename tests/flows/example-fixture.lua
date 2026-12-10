-- Change only the staged flow example at its explicit fixture hook. Real actor
-- registration, provider replies, and frontend reduction still run normally.
local function actor_step(steps, name)
  for i, step in ipairs(steps) do
    if step.actors and #step.actors == 1 and step.actors[1].name == name then
      return i, step
    end
  end
  error("flow fixture cannot find actor step: " .. name, 0)
end

local function gate_first(steps)
  local function take(name)
    local index, step = actor_step(steps, name)
    assert(step.before == nil, "flow fixture cannot move a step with an install hook")
    table.remove(steps, index)
    return step
  end
  local lead = take("lead-workflow")
  local reads = take("read-only-tools")
  local basic = take("basic-tools")
  local worktrees = take("git-worktree")
  local gate_index, gate = actor_step(steps, "tool-gate")
  table.insert(steps, gate_index, { before = function()
    local started = false
    nefor.bus.on_event(gate.actors[1].name .. ".hello", function()
      if started then return end
      started = true
      local actor = require("core.actor")
      actor.spawn(lead.actors[1])
      actor.spawn(reads.actors[1])
    end)
  end })
  table.insert(steps, gate_index + 2, basic)
  table.insert(steps, gate_index + 3, worktrees)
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
    -- A disposable checkout or a missing stamp: report this engine version.
    local version = os.getenv("NEFOR_FLOW_ENGINE_VERSION")
    if version then nefor.engine.version = function() return version end end
  elseif phase == "composition-start" then
    if id == "F-busy-and-cancel/automatic-compaction" then compaction_translator() end
    if os.getenv("NEFOR_FLOW_DROP_PROVIDER_SELECTION") == "1" then drop_provider_selection() end
    if cancel_hooks[id] then dofile(dir .. "/cancel-hook.lua") end
  elseif phase == "actor-start" then
    if id == "F-busy-and-cancel/in-flight-tool" then
      local _, basic = actor_step(value, "basic-tools")
      dofile(dir .. "/cancel-hook.lua")(basic.actors[1])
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
    elseif id == "F-sessions/rewind" then
      return dofile(dir .. "/gesture-frame.lua")(value)
    end
  end
  return value
end
