-- The `run-tool` node: runs a list of tool calls, a model's or the graph's own.
--
-- Every call goes to the tool gate, which decides about it and has it done. The replies
-- come in any order, and the node answers when it has them all, with a list in the order
-- of the calls. The list doesn't repeat what the tools returned: it says how each call
-- went and names the reply by its id. The model takes the replies from
-- turn/tool_replies.lua, everybody else from tool_outputs.lua.
local approval = require("nefor.tool_approval")
local node = require("nodes.node")
local replies = require("nodes.turn.tool_replies")
local tool = require("nefor.tool_protocol")
local uuid = require("core.envelope").uuid_lite
local M = { name = "mag-run-tool", kinds = { ["graph.node.run_tool"] = true } }
local files = { read_file = true, read_image = true, write_file = true }

local function variant(constructor, value) return { constructor = constructor, value = value } end

-- The model's turn that asked for the call, or nothing if the graph did.
local function turn_of(call)
  return call.caller.constructor == "Model" and call.caller.value or {}
end

local function request(firing, policy, call, index)
  local turn = turn_of(call)
  local run, params = firing.context, firing.params
  local id = run.scope .. "/tool:" .. uuid()
  local local_tools = turn.request_local_tools
  return tool.invoke {
    id = id, from = firing.node_id, name = call.name,
    cancel_group = turn.cancel_group,
    args = { name = call.name, args = call.args, allowlist = params.tools, approval_policy = policy,
      request_local_tools = local_tools and #local_tools > 0 and local_tools or nil,
      file_continuation = files[call.name] },
    invocation = {
      session_id = run.session_id, run_id = firing.run_id, run_scope = run.scope,
      actor_id = firing.node_id, model_actor_id = turn.actor_id or firing.node_id,
      capability_id = id, principal = run.principal, creator_policy = policy,
      conversation_id = turn.conversation_id or run.conversation_id, root_conversation_id = run.conversation_id,
      turn_id = turn.turn_id, provider = turn.provider, model = turn.model,
      tool_slot = { firing_id = firing.firing_id, index = index },
      tool_call_id = call.name == "read_image" and call.id or nil,
    },
  }
end

-- `outputs` is described in tool_outputs.lua.
function M.new(publish, outputs)
  local nodes = node.new(publish)

  local function open()
    return {
      batches = {}, -- those that wait for replies
      pending = {}, -- what a reply does, by the id of its call
      groups = {},  -- the batches that a turn can cancel
    }
  end

  local function forget(groups, batch)
    for id, group in pairs(groups) do
      if group == batch then groups[id] = nil end
    end
  end

  local function fire(runner, firing)
    local pending, groups = runner.pending, runner.groups
    local params = firing.params
    local policy, err = approval.from_mag(params.tool_approval_policy)
    if not policy then return nodes.fail(firing, err) end
    if not nefor.json.is_array(params.tools) then
      return nodes.fail(firing, "run-tool params.tools: provide an explicit list of tool names (use [] for no tools)")
    end
    local calls = firing.input.calls
    local results = nefor.json.mark_array({})
    local handle = { executor = firing.node_id, firing_id = firing.firing_id, results = results }
    local batch = { handle = handle, run_id = firing.run_id, ids = {}, count = #calls }
    local returned = {}
    runner.batches[batch] = true
    local left = #calls
    local function finish()
      runner.batches[batch] = nil
      forget(groups, batch)
      outputs.keep(firing.run_id, handle, returned)
      nodes.done(firing, "generic-tool.ToolHandle", handle)
    end
    if left == 0 then return finish() end
    for index, call in ipairs(calls) do
      local turn = turn_of(call)
      local origin = variant("Standalone", nefor.json.decode("null"))
      if turn.cancel_group then
        origin = variant("Conversation", turn.conversation_id)
        groups[turn.cancel_group] = batch
      end
      local function settle(how, value, reply)
        returned[index] = reply or { error = value }
        results[index] = { id = call.id, name = call.name, origin = origin, settlement = variant(how, value) }
        left = left - 1
        if left == 0 then finish() end
      end
      if type(call.args) ~= "table" or nefor.json.is_array(call.args) then
        settle("Unanswered", "Tool arguments must be a JSON object; pass {} for a tool with no arguments.")
      else
        local ask = request(firing, policy, call, index)
        batch.ids[index] = ask.id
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

  -- The turn is over. The gate refuses the calls that haven't started, and those that run
  -- go on to their end. So each still has a reply, and the node answers when it has them all.
  local function cancel_batch(runner, batch)
    for _, id in pairs(batch.ids) do
      if runner.pending[id] then publish(tool.cancel { id = id }) end
    end
  end

  local function cancel(runner)
    for batch in pairs(runner.batches) do cancel_batch(runner, batch) end
  end

  -- The node is gone, and what it runs has to stop.
  local function kill(runner)
    for batch in pairs(runner.batches) do
      for index = 1, batch.count do
        local id = batch.ids[index]
        if runner.pending[id] then publish(tool.kill { id = id }) end
      end
      replies.report_unused(publish, batch.run_id, batch.handle, "incomplete_batch_killed", batch.count)
    end
  end

  local hears = {
    [tool.result.kind] = function(runner, reply)
      if runner.pending[reply.id] then runner.pending[reply.id](reply) end
    end,
    ["mag.cancel_batch"] = function(runner, cancelled)
      local batch = runner.groups[cancelled.cancel_group]
      if batch then cancel_batch(runner, batch) end
    end,
  }

  return nodes.receiver(M.kinds, { open = open, fire = fire, interrupt = cancel, retire = kill,
    hear = function(runner, message) hears[message.kind](runner, message) end, heard = hears })
end

return M
