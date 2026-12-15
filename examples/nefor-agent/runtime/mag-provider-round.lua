-- A firing ends at the provider's answer. MAG sends ToolCalls through the
-- gate and tool-result, then brings the prepared messages back as Feedback.
-- The recorder stays here so each result closes the exchange it started.
local model = require("runtime.mag-model-turn")
local approval = require("nefor.tool_approval")
local json = require("nefor.json_copy")
local tool = require("libs.tool")
local M = { name = "mag-provider-round" }

local function identifier(value)
  return type(value) == "string" and value ~= ""
end

local function selection(value)
  if type(value) ~= "table" then return false end
  local effort = value.reasoning_effort
  return identifier(value.provider) and identifier(value.model)
    and type(effort) == "table" and type(effort.present) == "boolean" and type(effort.value) == "string"
    and type(value.provider_options) == "table" and not json.is_array(value.provider_options)
end

local function list(value)
  if type(value) ~= "table" then return false end
  local count = 0
  for _ in pairs(value) do count = count + 1 end
  return count == #value
end

local function surface(names, catalog, policy)
  if not list(names) then return nil, "expected a list of tools" end
  local specs = tool.request_tool_specs(names, catalog, nil, policy)
  local described = {}
  for _, spec in ipairs(specs) do described[spec.name] = spec end
  local ordered = nefor.json.mark_array({})
  for i, name in ipairs(names) do
    local spec = described[name] or catalog[name]
    if not identifier(name) or type(spec) ~= "table" or spec.name ~= name
        or not identifier(spec.owner) or type(spec.parameters) ~= "table" then
      return nil, "missing registered tool specification: " .. tostring(name)
    end
    ordered[i] = { name = name, owner = spec.owner, description = spec.description,
      parameters = spec.parameters, execution = spec.execution }
  end
  return { names = names, specs = ordered }
end

local function normalize(result, observed, tools)
  local raw = result.tool_calls
  if raw ~= nil and not list(raw) then return nil, "invalid provider tool calls" end
  if not raw or #raw == 0 then
    if #observed > 0 or result.finish_reason == "tool_calls" then
      return nil, "expected completed external tool calls"
    end
    return nil
  end
  if #tools.names == 0 then return nil, "provider requested tools with an empty toolset" end
  local calls, seen = nefor.json.mark_array({}), {}
  for i, call in ipairs(raw) do
    if type(call) ~= "table" or not identifier(call.id) or seen[call.id]
        or (call.type and call.type ~= "function") or call.runtime_result ~= nil then
      return nil, "invalid or duplicate provider tool call at index " .. i
    end
    local fn = call["function"] or call
    if type(fn) ~= "table" or not identifier(fn.name) then return nil, "missing tool name" end
    local args = fn.args
    if args == nil then args = fn.arguments end
    if type(args) == "string" then
      local ok, decoded = pcall(nefor.json.decode, args)
      if not ok then return nil, "invalid JSON arguments for " .. fn.name end
      args = decoded
    end
    if type(args) ~= "table" or json.is_array(args) then return nil, "expected object arguments for " .. fn.name end
    seen[call.id] = true
    calls[i] = { id = call.id, name = fn.name, args = args }
  end
  return calls
end

local function feedback(value, calls)
  local batch = type(value) == "table" and value.content
  if not list(batch) or #batch ~= #calls then return nil, "expected one prepared result per call" end
  local messages = {}
  for i, call in ipairs(calls) do
    local message = batch[i]
    if type(message) ~= "table" or message.role ~= "tool" or message.tool_call_id ~= call.id
        or message.name ~= call.name then return nil, "tool feedback mismatch at index " .. i end
    if not ((message.error == nil and type(message.content) == "string")
        or (type(message.error) == "string" and message.content == nil)) then
      return nil, "expected a prepared text tool result or error"
    end
    local size = message.original_size
    if size ~= nil and (type(size) ~= "number" or size <= 0 or math.tointeger(size) == nil) then
      return nil, "invalid prepared tool result size"
    end
    messages[i] = message
  end
  return messages
end

function M.new(publish, catalog)
  local actor = { name = M.name, kind = "mag.provider_round", normalize = normalize }

  local function done(fire, constructor, value)
    publish { kind = "graph.node.done", run_id = fire.run_id, node_id = fire.node_id,
      firing_id = fire.firing_id, output = { wire = "round.Output", value = { constructor = constructor, value = value } } }
  end

  function actor.finished(_, fire, result)
    done(fire, "Finished", result)
  end

  function actor.calls(fire, calls)
    done(fire, "ToolCalls", { calls = calls })
  end

  function actor.fire(node, fire)
    local function reject(reason) done(fire, "Finished", model.failure(reason)) end
    local input, params = fire.input, fire.params
    if type(input) ~= "table" then return reject("expected round.Input") end
    local kind, value = input.constructor, input.value
    if kind == "Options" then
      if not selection(value) then return reject("invalid generation selection") end
      -- Replace, never edit: an input already waiting for receipts has its own selection.
      node.selection = value
      return done(fire, "OptionsApplied", value)
    end
    local turn = node.turn
    local messages, policy, tools, err
    if kind == "Prompt" then
      if turn then return reject("provider turn already active") end
      if type(value) ~= "string" or type(params) ~= "table" or type(params.system) ~= "string"
          or not selection(params.selection) then return reject("invalid provider round prompt or settings") end
      policy, err = approval.from_mag(params.tool_approval_policy)
      if not policy then return reject(err) end
      tools, err = surface(params.tools, catalog, policy)
      if not tools then return reject(err) end
      node.selection = node.selection or params.selection
      messages = { { role = "user", content = value } }
    elseif kind == "Feedback" then
      if not turn or turn.phase ~= "feedback" then return reject("no outstanding tool batch") end
      messages, err = feedback(value, turn.calls)
      if not messages then
        turn.fire = fire
        return model.stop(node, err)
      end
    else
      return reject("unsupported provider round input")
    end
    if turn and turn.steer then
      for _, message in ipairs(turn.steer) do messages[#messages + 1] = message end
      turn.steer = nil
    end
    model.input(node, fire, node.selection, policy, messages, tools)
  end

  function actor.signal(node, body)
    if body.name == "steer" and type(body.message) == "table" and identifier(body.message.text) then
      -- Steer targets the next round of this turn only. If the turn ends
      -- without one, discard it rather than changing a later prompt.
      local turn = node.turn
      if not turn or turn.phase == "answer" or turn.phase == "closing" then return end
      turn.steer = turn.steer or {}
      turn.steer[#turn.steer + 1] = { role = "user", content = body.message.text }
    end
  end

  function actor.interrupt(node)
    if node.turn and node.turn.phase ~= "closing" then model.stop(node, "provider round interrupted", true) end
  end

  return model.receiver(publish, actor)
end

return function(node, catalog)
  return node(M, catalog)
end
