-- What the inspector shows of an agent while it works: what it asks the model and
-- its tools, the answer as it streams, and what the tools print and return.
--
-- The graph host (`mag`) asks for tools, and the config's own model node
-- (runtime/mag-stock-turn.lua) asks the model. What comes back names only the
-- request, so this file remembers which node of which workflow made it. A node
-- that was stopped can still have output on its way; that is left out.
local graph = require("nefor.graph_protocol")
local provider = require("nefor.provider_protocol")
local tool = require("nefor.tool_protocol")

local M = {}

-- What is shown of a model's answer. Its other events say how it went.
local ANSWER = { text_delta = true, reasoning_delta = true, tool_call = true }

-- Returns a function to call with every live message: whether the inspector
-- shows it.
function M.new(gate)
  local running = {}  -- the nodes that are part of a workflow now
  local asked_by = {} -- the node that made a request, by the request's id

  -- A config can send requests outside any workflow. They name no run, or no
  -- node, and match none.
  local function node(run_id, id) return ("%s/%s"):format(run_id, id) end

  local function asked(id, invocation)
    if not invocation then return end
    asked_by[id] = node(invocation.run_id, invocation.actor_id)
    return running[asked_by[id]]
  end
  local function answered(id) return running[asked_by[id]] end

  local on = {
    [graph.actor_spawned.kind] = function(b) running[node(b.run_id, b.id)] = true end,
    [graph.actor_killed.kind] = function(b) running[node(b.run_id, b.id)] = nil end,
    [provider.invoke_requested.kind] = function(b) return asked(b.request_id, b.invocation) end,
    [provider.event.kind] = function(b) return ANSWER[b.event] and answered(b.request_id) end,
    [tool.addressed(gate, tool.invoke).kind] = function(b) return asked(b.id, b.invocation) end,
    [tool.stream.kind] = function(b) return answered(b.id) end,
    [tool.result.kind] = function(b) return answered(b.id) end,
  }
  return function(msg)
    local handler = on[msg.kind]
    return handler and handler(msg.body)
  end
end

return M
