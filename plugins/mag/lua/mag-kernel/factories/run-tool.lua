local node_approval = require("node-approval")
-- File slots register a one-shot continuation with the MAG host. The gate
-- orders approval against cancellation; the graph only subscribes to the result.
-- The factory forwards the agent's policy and tool scope, then
-- emits one handle for the batch so the next turn sees all answers together.

local kinds = require("kinds")
local approval = require("nefor.tool_approval")
local json_data = require("nefor.json_copy")
local tool_protocol = require("nefor.tool_protocol")

local M = {}
local PROVIDER_CALLS = "generic-tool.ToolCalls"
local PENDING_CALLS = "nefor.tools.ToolCalls"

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
    },
  },

  params = {
    workflow_start_tool = "string?",
    -- The input node a deferred reply to workflow_start_tool enters through.
    workflow_results = "string?",
    model = "string?", provider = "string?", conversation_peer = "string?",
    tools = "table", -- required tool scope; an empty list allows no configured tools
    tool_approval_policy = "table", -- the agent's ToolApprovalPolicy; its name travels as `approval_policy`
  },
  template = { relocations = {
    { path = { "conversation_peer" }, shape = "actor_id", optional = true },
    { path = { "workflow_results" }, shape = "actor_id", optional = true },
  } },

  inputs = {
    calls = PROVIDER_CALLS,
    pending_calls = PENDING_CALLS,
  },

  outputs = {
    "generic-tool.ToolHandle",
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

  local function emit_results(results, control_metadata, interrupted, call_refs, discard_tool_batch, awaited)
    local refs = nefor.json.mark_array({})
    for i, result in ipairs(results) do
      local started = params.workflow_results and result.name == params.workflow_start_tool
        and result.completion_delivery == "async"
      local kind = tool_protocol.has_error(result) and "Failed" or started and "Started" or "Returned"
      if result.unanswered then kind = "Unanswered" end
      if interrupted[i] then kind = "Interrupted" end
      local ref = call_refs[i]
      local origin = ref and { constructor = "Conversation", value = ref.conversation_id }
        or { constructor = "Standalone", value = nefor.json.decode("null") }
      refs[i] = { origin = origin, id = result.id, name = result.name, settlement = { constructor = kind,
        value = (interrupted[i] or result.unanswered) and result.error or result.reply_id } }
    end
    local handle = { executor = id, firing_id = control_metadata.firing_id, results = refs }
    if deps.remember_results and #results > 0 then
      deps.remember_results(handle, results, discard_tool_batch, awaited)
    end
    emit(sign({ kind = "generic-tool.ToolHandle", value = handle, control_metadata = control_metadata }),
      nil, discard_tool_batch)
  end

  local function unused_slot(batch, index, result)
    local failed = tool_protocol.has_error(result)
    local ref = batch.call_refs[index]
    return { index = index, id = result.id, name = result.name,
      conversation_id = ref and ref.conversation_id,
      status = failed and "error" or "ok" }
  end

  local function unused_diagnostic(firing_id, reason, slots)
    return { kind = "unused_tool_results", firing_id = firing_id, reason = reason,
      slots = nefor.json.mark_array(slots) }
  end

  local function disposition(batch)
    local firing_id = batch.control_metadata and batch.control_metadata.firing_id
    local slots = {}
    for index = 1, batch.expected do
      local result = batch.results[index]
      if result and not batch.interrupted[index] then
        slots[#slots + 1] = unused_slot(batch, index, result)
      end
    end
    return function(reason)
      if slots and #slots > 0 and deps.diagnostic then
        deps.diagnostic(unused_diagnostic(firing_id, reason, slots))
      end
      slots = nil
    end
  end

  -- Assemble the ordered results of a complete batch into one ToolHandle,
  -- emit it, and signal deferred success. Slots are index-keyed so `results`
  -- matches the incoming call order regardless of answer arrival order.
  local function complete_batch(bid, batch)
    batches[bid] = nil
    local results = nefor.json.mark_array({})
    for i = 1, batch.expected do
      results[i] = batch.results[i]
    end
    local discard = disposition(batch)
    -- The inbox may still be alive after the model that issued the calls retires.
    if batch.model and not deps.model_active(batch.model) then
      discard("feedback_target_dead")
    elseif batch.standalone and deps.unused_tool_handle and deps.unused_tool_handle() then
      discard("standalone_without_consumer")
    end
    local metadata = batch.control_metadata
    emit_results(results, metadata, batch.interrupted, batch.call_refs, discard, batch.awaited)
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
      reply_id = activation.id,
      name = ref.name,
      output = activation.result,
      output_path = activation.output_path,
      full_tool_output_path = type(path) == "string" and path ~= "" and path or nil,
      error = activation.error,
      unanswered = activation.unanswered,
      completion_delivery = activation.completion_delivery,
    }
    batch.interrupted[ref.index] = activation.synthetic_interrupt
    if activation.synthetic_interrupt then batch.interruption = activation.error end
    if batch.received >= batch.expected then
      complete_batch(ref.batch, batch)
    end
    return nil
  end

  -- Fan a ToolCalls batch out to parallel capability.invokes; defer completion.
  -- Stock ToolCalls carry arrival.control_metadata alongside the typed value:
  --   cancel_group, tool_batch_context = { conversation_id, turn_id, provider,
  --     model, request_local_tools }, tool_result_refs = [{ index,
  --     conversation_id, tool_call_id }, ...] (one-based pending call order).
  -- The graph supplies the producing node; a shared executor must not cache it.
  local function handle_calls(input, firing_id)
    local message, input_tag = input.message.value, input.tag
    local metadata = input.arrival and input.arrival.control_metadata
    local calls = message.calls
    local context = metadata and metadata.tool_batch_context
    if deps.external_peer and (input.from ~= deps.external_peer or not context
        or type(context.conversation_id) ~= "string" or context.conversation_id == "") then
      return { status = "failed", failure = kinds.Failed,
        value = { kind = "missing_conversation_peer", actor = id, peer = deps.external_peer } }
    end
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
    if not firing_id then
      return { status = "failed", failure = kinds.Failed, value = { error = "missing tool firing id" } }
    end
    local control_metadata = { firing_id = firing_id, tool_result_refs = #call_refs > 0 and call_refs or nil }

    -- A degenerate empty batch has nothing to await: emit an empty handle and
    -- complete synchronously rather than deferring on zero outstanding calls
    -- (which would never resolve).
    if #calls == 0 then
      emit_results({}, control_metadata, {}, {})
      return { status = "ok" }
    end

    batch_seq = batch_seq + 1
    local bid = batch_seq
    local external = context and deps.model_active and deps.model_active(input.from) and input.from
    batches[bid] = { expected = #calls, received = 0, results = {}, interrupted = {}, call_refs = by_index,
      model = external, awaited = context and not external,
      standalone = input_tag == PENDING_CALLS, control_metadata = control_metadata,
      cancel_group = metadata and metadata.cancel_group }

    for i, call in ipairs(calls) do
      local call_name = call.name
      if type(call.args) ~= "table" or json_data.is_array(call.args) then
        batches[bid].results[i] = { id = call.id, name = call_name,
          unanswered = true, error = "Tool arguments must be a JSON object; pass {} for a tool with no arguments." }
        batches[bid].received = batches[bid].received + 1
      else
        local deferred_input = params.workflow_start_tool and call_name == params.workflow_start_tool
          and params.workflow_results or nil
        emit(sign({
          kind = "capability.invoke",
          cancel_group = metadata and metadata.cancel_group,
          capability = call_name,
          deferred_input = deferred_input,
          model_actor_id = context and input.from,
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

  -- deliver(activation) -> completion (work.lua, the kernel⇄factory
  -- contract). A reply activation is a correlated tool answer; any other is a
  -- graph delivery of a ToolCalls message.
  function instance.deliver(activation)
    activation = activation or {}
    if activation.kind == "reply" then
      return handle_reply(activation)
    end
    return handle_calls(activation.messages[1], activation.firing_id)
  end

  -- Routing cancels in-flight tool requests before this handler drops batches.
  function instance.handle_kill()
    local dropped = batches
    batches = {}
    -- These firings never published a handle. Graceful interrupt does not
    -- come here: its synthetic errors may complete a model-facing batch.
    for bid = 1, batch_seq do
      if dropped[bid] then disposition(dropped[bid])("incomplete_batch_killed") end
    end
  end

  -- Readiness confirmation (actor-model.md, Lifecycle): construction happens at
  -- the first activation, so this emit coincides with beginning work.
  emit(sign({ kind = kinds.ready }))

  return instance
end

return M
