-- A firing ends at the provider's answer. MAG sends ToolCalls through the
-- gate. Feedback identifies the replies to prepare for the next request.
-- The recorder stays here so each result closes the exchange it started.
local model = require("runtime.mag-model-turn")
local approval = require("nefor.tool_approval")
local tool = require("libs.tool")
local M = { name = "mag-provider-round" }
local identifier, selection, list = model.identifier, model.selection, model.list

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

local normalize = model.normalize

local feedback = require("runtime.mag-stock-feedback")
local unused = require("runtime.mag-result-index").unused

function M.new(publish, deps)
  local catalog = deps.catalog
  local actor = { name = M.name, kind = "mag.provider_round", normalize = normalize }

  -- Standalone tools have no conversation peer. Only an open round can
  -- use their handle; the graph chooses which round receives Feedback.
  function actor.accepts_standalone(node)
    return node.turn and node.turn.phase == "feedback"
  end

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
      if not turn or turn.phase ~= "feedback" then
        node.results.take(node.run_id, value, node.id)
        unused(node, value, "feedback_without_waiting_turn")
        return reject("no outstanding tool batch")
      end
      messages, err = feedback(node, value, {}, deps.projection)
      if not messages then
        unused(node, value, "feedback_rejected")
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

  actor.listen_private = deps.listen_private
  return model.receiver(publish, actor)
end

return function(node, catalog, projection, listen_private)
  return node(M, { projection = projection, catalog = catalog, listen_private = listen_private })
end
