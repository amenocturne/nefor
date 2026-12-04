local node_approval = require("node-approval")
-- File slots register a one-shot continuation with the MAG host. The gate
-- orders approval against cancellation; the graph only subscribes to the result.
-- The factory forwards the agent's policy and tool scope, then
-- emits one handle for the batch so the next turn sees all answers together.

local kinds = require("kinds")
local approval = require("nefor.tool_approval")
local json_data = require("nefor.json_copy")
local result_observation = require("result-observation")
local tool_protocol = require("nefor.tool_protocol")

local M = {}
local PROVIDER_CALLS = "generic-tool.ToolCalls"
local PENDING_CALLS = "nefor.tools.ToolCalls"
local WORKFLOW_RESULT = "nefor.turn.WorkflowResult"

M.declaration = {
  name = "run-tool",
  -- Makes the agent's tool calls with the agent's approval policy; each call
  -- is decided by the gate when it is made. As a node of a workflow someone
  -- applies, an agent may not have a wider policy than the agent applying it.
  approval = {
    noun = "agent",
    permission = { kind = "agent", parameter = "tool_approval_policy" },
    judge = node_approval.noop(),
    cancel = node_approval.noop(),
  },
  semantic = {
    input={kind="named",name="nefor.wire.ToolCalls",arguments={}},
    output={kind="named",name="nefor.wire.ToolHandle",arguments={}},
    inputs={
      {wire=PROVIDER_CALLS,type={kind="named",name="nefor.wire.ToolCalls",arguments={}}},
      {wire=PENDING_CALLS,type={kind="named",name="nefor.tools.ToolCalls",arguments={}}},
    },
    outputs={
      {wire="generic-tool.ToolHandle",type={kind="named",name="nefor.wire.ToolHandle",arguments={}}},
      -- Only tools_with_workflow_results declares this port on its actor.
      {wire=WORKFLOW_RESULT,type={kind="named",name=WORKFLOW_RESULT,arguments={}},required=false},
    },
  },

  params = {
    workflow_start_tool = "string?",
    model = "string?", provider = "string?", conversation_peer = "string?",
    tools = "table", -- required tool scope; an empty list allows no configured tools
    tool_approval_policy = "table", -- the agent's ToolApprovalPolicy; its name travels as `approval_policy`
  },
  template = { relocations = {
    { path = { "conversation_peer" }, shape = "actor_id", optional = true },
  } },

  inputs = {
    calls = PROVIDER_CALLS,
    pending_calls = PENDING_CALLS,
  },

  outputs = {
    "generic-tool.ToolHandle",
    WORKFLOW_RESULT,
  },

  signals = {
    "kill",
  },
}

-- construct(id, params, emit, deps) -> instance
function M.construct(id, params, emit, deps)
  params = params or {}
  deps = deps or {}

  local approval_policy, policy_error = approval.from_mag(params.tool_approval_policy)
  if not approval_policy then
    return nil, "run-tool actor params.tool_approval_policy: " .. policy_error
  end
  local tools = params.tools
  local scope_error = "run-tool actor params.tools: provide an explicit list of tool names (use [] for no tools)"
  if type(tools) ~= "table" or (next(tools) == nil and not json_data.is_array(tools)) then
    return nil, scope_error
  end
  local count = 0
  for key, name in pairs(tools) do
    if type(key) ~= "number" or key % 1 ~= 0 or key < 1 or type(name) ~= "string" then
      return nil, scope_error
    end
    count = count + 1
  end
  local allowlist = {}
  for i = 1, count do
    local name = tools[i]
    if name == nil then return nil, scope_error end
    allowlist[i] = name
  end
  nefor.json.mark_array(allowlist)
  local provider = params.provider
  local model = params.model

  local function sign(message)
    message.from = id
    return message
  end

  -- Per-instance batch state: batch id -> { expected, received, results, }.
  -- A batch is one ToolCalls activation; concurrent batches (single input
  -- fires per message) stay independent, disambiguated by the ref echoed on
  -- each reply.
  local batches = {}
  local batch_seq = 0

  local instance = { id = id }

  local function emit_results(results, control_metadata, discard_tool_batch)
    nefor.json.mark_array(results)
    emit(sign({ kind = "generic-tool.ToolHandle",
      value = { results = results }, results = results, control_metadata = control_metadata }),
      result_observation.batch("results", results), discard_tool_batch)
  end

  local function unused_slot(batch, firing_id, index, result)
    local failed = tool_protocol.has_error(result)
    local path = result.full_tool_output_path
    -- A producer-provided full artifact may be missing or unreadable;
    -- the forwarded preview is not a substitute for its bytes.
    local artifact_error
    if path == nil and deps.persist_tool_slot then
      local output = result.output
      if failed then output = result.error end
      path, artifact_error = deps.persist_tool_slot(firing_id, index, output)
    end
    local ref = batch.call_refs[index]
    return { index = index, id = result.id, name = result.name,
      conversation_id = ref and ref.conversation_id,
      status = failed and "error" or "ok", path = path, artifact_error = artifact_error }
  end

  local function unused_diagnostic(firing_id, reason, slots)
    return { kind = "unused_tool_results", firing_id = firing_id, reason = reason,
      slots = nefor.json.mark_array(slots) }
  end

  local function observe_unused(batch, reason)
    local firing_id = batch.control_metadata and batch.control_metadata.firing_id
    if not firing_id or not deps.diagnostic then return end
    if batch.disposed then return end
    batch.disposed = true
    local slots = {}
    for index = 1, batch.expected do
      local result = batch.results[index]
      if result and not batch.interrupted[index] then
        slots[#slots + 1] = unused_slot(batch, firing_id, index, result)
      end
    end
    if #slots > 0 then deps.diagnostic(unused_diagnostic(firing_id, reason, slots)) end
  end

  -- The correlation owner closes the request before calling this. The
  -- result is deliberately not stored in the resumable ToolHandle batch.
  function instance.record_prepared_write(ref, output)
    local batch = batches[ref.batch]
    local firing_id = batch and batch.control_metadata and batch.control_metadata.firing_id
    if ref.name ~= "write_file" or not firing_id or batch.results[ref.index] ~= nil then return nil end
    local slot = unused_slot(batch, firing_id, ref.index,
      { id = ref.call_id, name = ref.name, output = output })
    if not slot.path and not slot.artifact_error then slot.artifact_error = "unavailable" end
    return deps.prepare_diagnostic(unused_diagnostic(firing_id, "prepared_write_cutoff", { slot }))
  end

  -- Assemble the ordered results of a complete batch into one ToolHandle,
  -- emit it, and signal deferred success. Slots are index-keyed so `results`
  -- matches the incoming call order regardless of answer arrival order.
  local function complete_batch(bid, batch)
    batches[bid] = nil
    local results = {}
    for i = 1, batch.expected do
      results[i] = batch.results[i]
    end
    if batch.standalone and deps.unused_tool_handle and deps.unused_tool_handle() then
      observe_unused(batch, "standalone_without_consumer")
    end
    local metadata = batch.control_metadata
    if batch.standalone and batch.interruption then
      metadata.interruption = batch.interruption
    end
    emit_results(results, metadata, function(reason)
      observe_unused(batch, reason)
    end)
    -- Deferred completion resolves: async success so the kernel emits mag.Unit
    -- along dependency edges. The reply delivery returns nil.
    emit(sign({ kind = batch.cancel_group and batch.interruption and "mag.idle" or kinds.complete }))
  end

  -- A correlated tool answer. Fill its slot; fire only on the complete batch.
  local function handle_reply(activation)
    local ref = activation.ref or {}
    local batch = batches[ref.batch]
    if not batch or batch.results[ref.index] ~= nil then
      -- Batch gone (killed, or a duplicate/late reply): not an activation.
      return nil
    end
    local path = activation.full_tool_output_path
    batch.received = batch.received + 1
    batch.results[ref.index] = {
      id = ref.call_id,
      name = ref.name,
      output = activation.result,
      output_path = activation.output_path,
      full_tool_output_path = type(path) == "string" and path ~= "" and path or nil,
      error = activation.error,
      completion_delivery = activation.completion_delivery,
    }
    batch.interrupted[ref.index] = activation.synthetic_interrupt
    if activation.synthetic_interrupt then batch.interruption = activation.error end
    if batch.received >= batch.expected then
      complete_batch(ref.batch, batch)
    end
    return nil, true
  end

  -- Fan a ToolCalls batch out to parallel capability.invokes; defer completion.
  local function handle_calls(message, input_tag, firing_id, metadata)
    local calls = message.calls
    local context = metadata and metadata.tool_batch_context
    local local_tools = input_tag == PROVIDER_CALLS and message.request_local_tools
    local conversation_id, batch_provider, batch_model = nil, provider, model
    if context then
      conversation_id, batch_provider, batch_model = context.conversation_id, context.provider, context.model
      local_tools = context.request_local_tools
    end
    local call_refs, by_index = nefor.json.mark_array({}), {}
    for _, ref in ipairs(metadata and metadata.tool_result_refs or {}) do
      local call = calls[ref.index]
      if call and call.id == ref.tool_call_id then
        by_index[ref.index] = ref
        call_refs[#call_refs + 1] = ref
      end
    end
    local control_metadata = (firing_id or input_tag == PENDING_CALLS) and { firing_id = firing_id,
      tool_result_refs = #call_refs > 0 and call_refs or nil } or nil

    -- A degenerate empty batch has nothing to await: emit an empty handle and
    -- complete synchronously rather than deferring on zero outstanding calls
    -- (which would never resolve).
    if #calls == 0 then
      emit_results({}, control_metadata)
      return { status = "ok" }
    end

    batch_seq = batch_seq + 1
    local bid = batch_seq
    batches[bid] = { expected = #calls, received = 0, results = {}, interrupted = {}, call_refs = by_index,
      standalone = input_tag == PENDING_CALLS, control_metadata = control_metadata,
      cancel_group = metadata and metadata.cancel_group }

    for i, call in ipairs(calls) do
      local call_name = call.name
      if type(call.args) ~= "table" or json_data.is_array(call.args) then
        batches[bid].results[i] = { id = call.id, name = call_name,
          error = "Tool arguments must be a JSON object; pass {} for a tool with no arguments." }
        batches[bid].received = batches[bid].received + 1
      else
        local deferred_output = params.workflow_start_tool and call_name == params.workflow_start_tool and WORKFLOW_RESULT or nil
        emit(sign({
          kind = "capability.invoke",
          cancel_group = metadata and metadata.cancel_group,
          capability = call_name,
          deferred_output = deferred_output,
          control_metadata = deferred_output and metadata and metadata.task_occurrence and {task_occurrence=metadata.task_occurrence} or nil,
          conversation_id = conversation_id,
          turn_id = context and context.turn_id,
          provider = batch_provider,
          model = batch_model,
          -- Invocation args forwarded verbatim by routing as the tool.invoke
          -- payload, carrying the per-node gating alongside the tool name/args.
          request = {
            name = call_name,
            args = call.args,
            allowlist = allowlist,
            request_local_tools = local_tools and #local_tools > 0 and local_tools or nil,
            approval_policy = approval_policy,
            file_continuation = (call_name == "read_file" or call_name == "read_image"
              or call_name == "write_file") or nil,
          },
          -- Opaque correlation ref, echoed back on the reply: which batch + slot,
          -- plus the model's call id / name for the assembled result entry.
          ref = { batch = bid, index = i, call_id = call.id, name = call_name },
          tool_slot = firing_id and { firing_id = firing_id, index = i } or nil,
        }))
      end
    end
    local batch = batches[bid]
    if batch and batch.received == batch.expected then complete_batch(bid, batch) end
    return { status = "pending" }
  end

  -- deliver(activation) -> completion (routing.lua, the kernel⇄factory
  -- contract). A reply activation is a correlated tool answer; any other is a
  -- graph delivery of a ToolCalls message.
  function instance.deliver(activation)
    activation = activation or {}
    if activation.kind == "reply" then
      return handle_reply(activation)
    end
    local input = activation.messages[1]
    return handle_calls(input.message.value, input.tag, activation.firing_id,
      input.arrival and input.arrival.control_metadata)
  end

  -- Routing cancels in-flight tool requests before this handler drops batches.
  function instance.handle_kill()
    local dropped = batches
    batches = {}
    -- These firings never published a handle. Graceful interrupt does not
    -- come here: its synthetic errors may complete a model-facing batch.
    for bid = 1, batch_seq do
      if dropped[bid] then observe_unused(dropped[bid], "incomplete_batch_killed") end
    end
  end

  -- Readiness confirmation (actor-model.md, Lifecycle): construction happens at
  -- the first activation, so this emit coincides with beginning work.
  emit(sign({ kind = kinds.ready }))

  return instance
end

return M
