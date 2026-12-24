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
  local deferred = call.name == params.workflow_start_tool and params.workflow_results or nil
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
      tool_slot = { firing_id = firing.firing_id, index = index }, deferred_input = deferred,
      tool_call_id = call.name == "read_image" and call.id or nil,
    },
  }
end

-- `outputs` is described in tool_outputs.lua.
function M.new(publish, outputs)
  local pending, groups = {}, {} -- what a reply does, by the id of its call; the batches a turn can cancel

  local function forget(batch)
    for id, group in pairs(groups) do
      if group.batch == batch then groups[id] = nil end
    end
  end

  local function fire(batches, firing)
    local params = firing.params
    local policy, err = approval.from_mag(params.tool_approval_policy)
    if not policy then return publish(node.failed(firing, err)) end
    if not nefor.json.is_array(params.tools) then
      return publish(node.failed(firing, "run-tool params.tools: provide an explicit list of tool names (use [] for no tools)"))
    end
    local calls = firing.input.calls
    local results = nefor.json.mark_array({})
    local handle = { executor = firing.node_id, firing_id = firing.firing_id, results = results }
    local batch = { handle = handle, run_id = firing.run_id, ids = {}, count = #calls }
    local returned = {}
    batches[batch] = true
    local left = #calls
    local function finish()
      batches[batch] = nil
      forget(batch)
      if batch.abandoned then replies.report_unused(publish, batch.run_id, handle, "feedback_target_dead") end
      outputs.keep(firing.run_id, handle, returned)
      publish(node.done(firing, "generic-tool.ToolHandle", handle))
    end
    if left == 0 then return finish() end
    for index, call in ipairs(calls) do
      local turn = turn_of(call)
      local origin = variant("Standalone", nefor.json.decode("null"))
      if turn.cancel_group then
        origin = variant("Conversation", turn.conversation_id)
        groups[turn.cancel_group] = { batch = batch, model = turn.actor_id }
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
          if reply.synthetic_interrupt then return settle("Interrupted", reply.error) end
          if reply.unanswered then return settle("Unanswered", reply.error) end
          local started = ask.invocation.deferred_input and reply.completion_delivery == "async"
          local output = reply.output
          if output == nil then output = reply.result end
          settle(tool.has_error(reply) and "Failed" or started and "Started" or "Returned", reply.id, {
            id = reply.id, output = output, error = reply.error, output_path = reply.output_path,
            full_tool_output_path = reply.full_tool_output_path })
        end
        publish(ask)
      end
    end
  end

  local function cancel(batches, retired, reason)
    for batch in pairs(batches) do
      for index = 1, batch.count do
        local id = batch.ids[index]
        if pending[id] then
          publish(tool.cancel { id = id })
          if retired then pending[id] = nil
          else pending[id]({ synthetic_interrupt = true, error = reason or "interrupted" }) end
        end
      end
      if retired then forget(batch) end
      if retired then replies.report_unused(publish, batch.run_id, batch.handle, "incomplete_batch_killed", batch.count) end
    end
  end
  local receive = node.receiver(M.kinds, { open = function() return {} end, fire = fire,
    interrupt = function(batches) cancel(batches, false) end, retire = function(batches) cancel(batches, true) end })

  -- The model that waits for a batch is gone. Its tools go on, and nobody reads the results.
  local function model_retired(run_id, node_id)
    for _, group in pairs(groups) do
      if group.batch.run_id == run_id and group.model == node_id then group.batch.abandoned = true end
    end
  end

  return function(body)
    if body.kind == "mag.cancel_batch" then
      local group = groups[body.cancel_group]
      if group then cancel({ [group.batch] = true }, false, body.reason) end
      return
    end
    if body.kind == "graph.node.cancel" and body.reason == "retired" then model_retired(body.run_id, body.node_id) end
    if body.kind == tool.result.kind and pending[body.id] then return pending[body.id](body) end
    receive(body)
  end
end

return M
