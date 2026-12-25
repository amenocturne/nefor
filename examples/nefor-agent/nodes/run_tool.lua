-- The `run-tool` node: runs a list of tool calls that the graph makes itself. Those of a model
-- are for the `tools` node (tools.lua).
--
-- Every call goes to the tool gate, which decides about it and has it done. The replies
-- come in any order, and the node answers when it has them all, with a list in the order
-- of the calls. The list doesn't repeat what the tools returned: it says how each call
-- went and names the reply by its id. Whoever reads the list gets the replies from
-- tool_outputs.lua.
local approval = require("nefor.tool_approval")
local node = require("nodes.node")
local tool = require("nefor.tool_protocol")
local uuid = require("core.envelope").uuid_lite
local M = { name = "mag-run-tool", kinds = { ["graph.node.run_tool"] = true } }
local files = { read_file = true, read_image = true, write_file = true }

local function variant(constructor, value) return { constructor = constructor, value = value } end

local function request(firing, policy, call, index)
  local run, params = firing.context, firing.params
  local id = run.scope .. "/tool:" .. uuid()
  return tool.invoke {
    id = id, from = firing.node_id, name = call.name,
    args = { name = call.name, args = call.args, allowlist = params.tools, approval_policy = policy,
      file_continuation = files[call.name] },
    invocation = {
      session_id = run.session_id, run_id = firing.run_id, run_scope = run.scope,
      actor_id = firing.node_id, capability_id = id, principal = run.principal, creator_policy = policy,
      conversation_id = run.conversation_id,
      tool_slot = { firing_id = firing.firing_id, index = index },
      tool_call_id = call.name == "read_image" and call.id or nil,
    },
  }
end

-- `outputs` is described in tool_outputs.lua.
function M.new(publish, outputs)
  local nodes = node.new(publish)

  -- What the reply to each call that runs does, by the id of the call.
  local function open() return {} end

  local function fire(pending, firing)
    local params = firing.params
    local policy, err = approval.from_mag(params.tool_approval_policy)
    if not policy then return nodes.fail(firing, err) end
    if not nefor.json.is_array(params.tools) then
      return nodes.fail(firing, "run-tool params.tools: provide an explicit list of tool names (use [] for no tools)")
    end
    local calls = firing.input.calls
    local results = nefor.json.mark_array({})
    local handle = { executor = firing.node_id, firing_id = firing.firing_id, results = results }
    local returned = {}
    local left = #calls
    local function finish()
      outputs.keep(firing.run_id, handle, returned)
      nodes.done(firing, "generic-tool.ToolHandle", handle)
    end
    if left == 0 then return finish() end
    for index, call in ipairs(calls) do
      local function settle(how, value, reply)
        returned[index] = reply or { error = value }
        results[index] = { id = call.id, name = call.name, settlement = variant(how, value) }
        left = left - 1
        if left == 0 then finish() end
      end
      if type(call.args) ~= "table" or nefor.json.is_array(call.args) then
        settle("Unanswered", "Tool arguments must be a JSON object; pass {} for a tool with no arguments.")
      else
        local ask = request(firing, policy, call, index)
        pending[ask.id] = function(reply)
          pending[ask.id] = nil
          if reply.unanswered then return settle("Unanswered", reply.error) end
          local output = reply.output
          if output == nil then output = reply.result end
          settle(tool.has_error(reply) and "Failed" or "Returned", reply.id, {
            id = reply.id, output = output, error = reply.error, output_path = reply.output_path,
            full_tool_output_path = reply.full_tool_output_path })
        end
        publish(ask)
      end
    end
  end

  local function tell_running(pending, message)
    for id in pairs(pending) do publish(message { id = id }) end
  end

  -- The run is interrupted. The gate refuses the calls that haven't started, and those that run
  -- go on to their end. So each still has a reply, and the node answers when it has them all.
  local function cancel(pending) tell_running(pending, tool.cancel) end

  -- The node is gone, and what it runs has to stop.
  local function kill(pending) tell_running(pending, tool.kill) end

  local hears = {
    [tool.result.kind] = function(pending, reply)
      if pending[reply.id] then pending[reply.id](reply) end
    end,
  }

  return nodes.receiver(M.kinds, { open = open, fire = fire, interrupt = cancel, retire = kill,
    hear = function(pending, message) hears[message.kind](pending, message) end, heard = hears })
end

return M
