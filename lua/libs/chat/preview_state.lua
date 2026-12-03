-- TUI-local projection of generic MAG and capability facts.
-- MAG owns canonical actor/arrival/firing data; this consumer chooses aliases,
-- transcript groupings, and display-oriented state without emitting anything.
local graph_protocol = require("nefor.graph_protocol")
local tool_protocol = require("nefor.tool_protocol")
local provider_protocol = require("nefor.provider_protocol")
local common = require("libs.chat.common")
local shallow_merge = common.shallow_merge

local M = { STALE_MS = 30000 }

local function is_json_null(value)
  if type(value) ~= "userdata" then return false end
  if type(nefor) ~= "table" or type(nefor.json) ~= "table"
      or type(nefor.json.is_null) ~= "function" then return true end
  local ok, result = pcall(nefor.json.is_null, value)
  return ok and result == true
end

local function present(value) return value ~= nil and not is_json_null(value) end

local function copy_map(values)
  local out = {}
  for k, v in pairs(values or {}) do out[k] = v end
  return out
end

local function copy_array(values)
  local out = {}
  for i, v in ipairs(values or {}) do out[i] = v end
  return out
end

local function put_node(state, run_id, actor_id, fn)
  local all = copy_map(state.node_previews)
  local run = copy_map(all[run_id])
  run[actor_id] = fn(run[actor_id] or { states = {}, streams = {}, inputs = {}, outputs = {} })
  all[run_id] = run
  return shallow_merge(state, { node_previews = all })
end

local function append_stream(state, run_id, actor_id, binding, value, now_ms, metadata)
  local seq = (state.projection_seq or 0) + 1
  local next_state = put_node(state, run_id, actor_id, function(prev)
    local next = copy_map(prev)
    next.last_activity_ms, next.last_activity_kind = now_ms, binding
    next.streams = copy_map(prev.streams)
    local values = copy_array(next.streams[binding])
    local previous = values[#values]
    local previous_value = previous and previous.value
    if type(previous_value) == "table" and type(value) == "table"
        and previous_value.kind == value.kind
        and (value.kind == "reasoning" or value.kind == "assistant"
          or value.kind == "stdout" or value.kind == "stderr")
        and previous.batch_id == (metadata or {}).batch_id
        and previous.capability_id == (metadata or {}).capability_id
        and type(previous_value.text) == "string" and type(value.text) == "string" then
      local joined = copy_map(previous_value)
      joined.text = previous_value.text .. value.text
      values[#values] = { value = joined, seq = previous.seq, at_ms = now_ms,
        batch_id = previous.batch_id, capability_id = previous.capability_id }
    else
      local item = { value = value, seq = seq, at_ms = now_ms }
      for key, detail in pairs(metadata or {}) do item[key] = detail end
      values[#values + 1] = item
    end
    next.streams[binding] = values
    return next
  end)
  return shallow_merge(next_state, { projection_seq = seq })
end

function M.set_scope(state, scope, run_id)
  if type(scope) ~= "string" or scope == "" or type(run_id) ~= "string" then return state end
  local scopes = copy_map(state.scope_to_run)
  scopes[scope] = run_id
  return shallow_merge(state, { scope_to_run = scopes })
end

function M.spawn(state, run_id, actor_id, factory, spec, now_ms)
  if type(run_id) ~= "string" or type(actor_id) ~= "string" then return state end
  return put_node(state, run_id, actor_id, function(prev)
    local next = copy_map(prev)
    next.factory, next.status = factory, "pending"
    next.spec = type(spec) == "table" and spec or {}
    next.params = next.spec.params or {}
    if factory == "source" or factory == "nefor.factory.source" then
      next.source_fact = {
        value = next.params.value,
        semantic_type_id = next.params.value_type,
        semantic_type = next.spec.semantic_type or next.spec.output_type,
        constructor_id = next.params.value_type,
        wire = "nefor.graph.Value",
        from = actor_id,
        provenance = "authored source value",
      }
    end
    next.spawned_at_ms, next.last_activity_ms = now_ms, now_ms
    next.active_ms = next.active_ms or 0
    return next
  end)
end

function M.lifecycle(state, run_id, actor_id, status, now_ms, detail)
  if not (((state.node_previews or {})[run_id] or {})[actor_id]) then return state end
  return put_node(state, run_id, actor_id, function(prev)
    local next = copy_map(prev)
    next.status, next.last_activity_ms = status, now_ms
    if detail ~= nil then next.lifecycle_detail = detail end
    if status == "working" then
      next.started_at_ms = prev.started_at_ms or now_ms
      if prev.status ~= "working" and prev.status ~= "running" then
        next.activation_started_at_ms = now_ms
        next.settled_at_ms = nil
      end
    elseif status == "idle" and (prev.status == "working" or prev.status == "running") then
      next.active_ms = (prev.active_ms or 0)
        + now_ms - (prev.activation_started_at_ms or now_ms)
      next.settled_at_ms = now_ms
    end
    if status == "done" or status == "failed" or status == "killed" then next.finished_at_ms = now_ms end
    return next
  end)
end

function M.finish_run(state, run_id, status, now_ms)
  local existing = (state.node_previews or {})[run_id]
  if not existing then return state end
  local all = copy_map(state.node_previews)
  local run = {}
  for id, node in pairs(existing) do
    local next = copy_map(node)
    if (next.status == "working" or next.status == "running")
        and next.settled_at_ms == nil then
      next.active_ms = (next.active_ms or 0)
        + now_ms - (next.activation_started_at_ms or now_ms)
      next.settled_at_ms = now_ms
    end
    if next.status ~= "killed" and next.status ~= "failed" then next.status = status end
    next.finished_at_ms = next.finished_at_ms or now_ms
    run[id] = next
  end
  all[run_id] = run
  return shallow_merge(state, { node_previews = all })
end

-- A late artifact updates only an already observed arrival; it is not a
-- second arrival, firing, preview, or activity notification.
function M.arrival_artifact(state, msg)
  local all = state.mag_arrivals or {}
  local run = all[msg.run_id]
  local original = run and run[msg.arrival_id]
  local status = msg.status
  if not original or original.arrival_artifact or (status ~= "written" and status ~= "collision" and status ~= "failed") then
    return state
  end
  local path = status == "written" and msg.output_path or nil
  if status == "written" and (type(path) ~= "string" or path == "") then return state end
  local rows, next_run = copy_map(all), copy_map(run)
  next_run[msg.arrival_id] = shallow_merge(original, { arrival_artifact = { status = status, output_path = path } })
  rows[msg.run_id] = next_run
  return shallow_merge(state, { mag_arrivals = rows })
end

function M.arrival(state, msg, now_ms)
  local run_id, arrival_id = msg.run_id, msg.arrival_id
  if type(run_id) ~= "string" or type(arrival_id) ~= "string" then return state end
  local all = copy_map(state.mag_arrivals)
  local run = copy_map(all[run_id])
  run[arrival_id] = msg
  all[run_id] = run
  local next = shallow_merge(state, { mag_arrivals = all })
  local actor_id = msg.from
  if not (((next.node_previews or {})[run_id] or {})[actor_id]) then return next end
  return put_node(next, run_id, actor_id, function(prev)
    local node = copy_map(prev)
    node.outputs = copy_map(prev.outputs)
    local binding = type(msg.wire) == "string" and msg.wire or msg.semantic_type_id or "output"
    node.outputs[binding], node.outputs.last = msg.value, msg.value
    node.output_facts = copy_map(prev.output_facts)
    local fact = {
      value = msg.value,
      semantic_type_id = msg.semantic_type_id,
      semantic_type = msg.semantic_type,
      constructor_id = msg.constructor_id,
      wire = msg.wire,
      from = msg.from,
      arrival_id = msg.arrival_id,
      at_ms = now_ms,
    }
    node.output_facts[binding], node.output_facts.last = fact, fact
    if node.source_fact then node.source_fact = fact end
    node.last_activity_ms, node.last_activity_kind = now_ms, "output"
    return node
  end)
end

function M.firing(state, msg, now_ms)
  local run_id, actor_id = msg.run_id, msg.id
  local arrivals = (state.mag_arrivals or {})[run_id] or {}
  if type(run_id) ~= "string" or type(actor_id) ~= "string"
      or not (((state.node_previews or {})[run_id] or {})[actor_id]) then return state end
  if type(msg.firing_id) == "string" then
    local firings = copy_map(state.mag_firings)
    local run = copy_map(firings[run_id])
    run[msg.firing_id] = msg.arrivals
    firings[run_id] = run
    state = shallow_merge(state, { mag_firings = firings })
  end
  return put_node(state, run_id, actor_id, function(prev)
    local node, values = copy_map(prev), {}
    node.inputs = copy_map(prev.inputs)
    node.input_arrivals = copy_map(prev.input_arrivals)
    for _, ref in ipairs(msg.arrivals or {}) do
      local arrival = arrivals[ref.arrival_id]
      if arrival then
        local binding = type(arrival.wire) == "string" and arrival.wire
          or arrival.semantic_type_id or msg.port or "input"
        node.inputs[binding] = arrival.value
        node.input_arrivals[binding] = ref.arrival_id
        values[#values + 1] = arrival.value
      end
    end
    if #values == 1 then node.inputs.last = values[1]
    elseif #values > 1 then node.inputs.last = values end
    if tostring(node.factory or ""):gsub("^nefor%.factory%.", "") == "run-tool" then
      local identity = {}
      for _, ref in ipairs(msg.arrivals or {}) do
        if type(ref.arrival_id) == "string" then identity[#identity + 1] = ref.arrival_id end
      end
      -- The firing's canonical input arrivals identify the ToolCalls activation.
      -- Results may arrive after a newer firing, so only this event selects a batch.
      node.latest_tool_batch = msg.firing_id or table.concat(identity, "\0")
    end
    node.last_activity_ms, node.last_activity_kind = now_ms, "firing"
    return node
  end)
end

function M.diagnostic(state, msg, now_ms)
  if type(msg.run_id) ~= "string" or type(msg.from) ~= "string"
      or type(msg.diagnostic) ~= "table" then return state end
  local d = msg.diagnostic
  -- The executor records this disposition only for slots known not to have
  -- entered model context. The reason explains the disposition, not its meaning.
  if d.kind == "unused_tool_results" and type(d.firing_id) == "string" then
    return put_node(state, msg.run_id, msg.from, function(prev)
      local node = copy_map(prev)
      node.unused_tool_results = copy_map(prev.unused_tool_results)
      local slots = copy_map(node.unused_tool_results[d.firing_id])
      for _, slot in ipairs(d.slots or {}) do slots[slot.index] = slot end
      node.unused_tool_results[d.firing_id] = slots
      return node
    end)
  end
  return append_stream(state, msg.run_id, msg.from, "diagnostic",
    { kind = "diagnostic", value = d }, now_ms)
end

local function owner_from_invocation(state, msg)
  local invocation = msg.invocation
  if type(invocation) ~= "table" or type(invocation.run_id) ~= "string"
      or type(invocation.actor_id) ~= "string" then return nil end
  if not (((state.node_previews or {})[invocation.run_id] or {})[invocation.actor_id]) then return nil end
  local node = ((state.node_previews or {})[invocation.run_id] or {})[invocation.actor_id]
  local slot = type(invocation.tool_slot) == "table" and invocation.tool_slot or nil
  return { run_id = invocation.run_id, actor_id = invocation.actor_id,
    name = msg.name or msg.tool, tool_slot = slot,
    batch_id = slot and slot.firing_id or node.latest_tool_batch }
end

function M.result_key(ref)
  local function part(id) return #id .. ":" .. id end
  if ref.disposition == "never_model_facing" then
    return "unused:" .. part(ref.run_id) .. part(ref.firing_id) .. part(tostring(ref.index))
  end
  return part(ref.run_id) .. part(ref.firing_id) .. part(tostring(ref.index))
    .. part(ref.conversation_id) .. ref.tool_call_id
end

function M.tool_result_ref(state, run_id, firing_id, index, actor_id)
  local node = M.node(state, run_id, actor_id)
  local unused = node and (node.unused_tool_results or {})[firing_id]
  local slot = unused and unused[index]
  if slot then
    return { disposition = "never_model_facing", run_id = run_id, firing_id = firing_id,
      index = index, tool_call_id = slot.id, path = slot.path, artifact_error = slot.artifact_error }
  end
  local firing = ((state.mag_firings or {})[run_id] or {})[firing_id]
  local arrivals = (state.mag_arrivals or {})[run_id] or {}
  for _, input in ipairs(firing or {}) do
    local arrival = arrivals[input.arrival_id]
    local metadata = arrival and arrival.control_metadata
    for _, ref in ipairs(type(metadata) == "table" and metadata.tool_result_refs or {}) do
      if ref.index == index and type(ref.conversation_id) == "string" and ref.conversation_id ~= ""
          and type(ref.tool_call_id) == "string" and ref.tool_call_id ~= "" then
        return { run_id = run_id, firing_id = firing_id, index = index,
          conversation_id = ref.conversation_id, tool_call_id = ref.tool_call_id }
      end
    end
  end
end

-- The tool-result adapter keeps the handle's slot order in its prepared turn.
-- Follow its input firing rather than guessing by a provider-local call ID.
-- This keyspace and ref are separate from conversation tool result lookups.
function M.arrival_artifact_ref(state, run_id, arrival_id)
  local run = (state.mag_arrivals or {})[run_id]
  local row = run and run[arrival_id]
  local artifact = row and row.arrival_artifact
  if not artifact then return nil end
  return { disposition = "original_arrival_artifact", run_id = run_id, arrival_id = arrival_id,
    status = artifact.status, path = artifact.output_path }
end

function M.arrival_artifact_key(ref)
  return tostring(#ref.run_id) .. ":" .. ref.run_id .. ref.arrival_id
end

function M.result_slots(state, run_id, arrival_id)
  local arrivals = (state.mag_arrivals or {})[run_id] or {}
  local arrival = arrivals[arrival_id]
  local metadata = arrival and arrival.control_metadata
  if type(metadata) ~= "table" or type(arrival.value) ~= "table" then return nil end
  local payload = type(arrival.value.value) == "table" and arrival.value.value or arrival.value
  local firing_id, slots, executor
  if arrival.wire == "generic-tool.ToolHandle" then
    firing_id, slots, executor = metadata.firing_id, payload.results, arrival.from
  elseif arrival.wire == "generic-provider.ProviderOut" and metadata.tool_result_input_firing_id then
    local inputs = ((state.mag_firings or {})[run_id] or {})[metadata.tool_result_input_firing_id]
    for _, input in ipairs(inputs or {}) do
      local handle = arrivals[input.arrival_id]
      if handle and handle.wire == "generic-tool.ToolHandle" and type(handle.control_metadata) == "table" then
        firing_id, slots, executor = handle.control_metadata.firing_id, payload.content, handle.from
        break
      end
    end
  end
  if not firing_id or type(slots) ~= "table" then return nil end
  local refs = {}
  for index in ipairs(slots) do refs[index] = M.tool_result_ref(state, run_id, firing_id, index, executor) end
  if next(refs) then return slots, refs end
end

function M.activity_result_ref(state, item)
  local owner = (state.capability_owners or {})[item.capability_id]
  local slot = owner and owner.tool_slot
  if slot then return M.tool_result_ref(state, owner.run_id, slot.firing_id, slot.index, owner.actor_id) end
end

local function causal_capability_id(msg)
  local invocation = msg.invocation
  if type(invocation) == "table" and type(invocation.capability_id) == "string"
      and invocation.capability_id ~= "" then return invocation.capability_id end
  return msg.request_id or msg.id
end

local function mark_capability_phase(state, id, phase)
  local phases = copy_map(state.capability_phases)
  local capability = copy_map(phases[id])
  if capability[phase] then return state, false end
  capability[phase] = true
  phases[id] = capability
  return shallow_merge(state, { capability_phases = phases }), true
end

function M.observe_capability(state, msg, now_ms, manager_preview)
  local kind = msg.kind or ""
  local id = causal_capability_id(msg)
  local owners = state.capability_owners or {}
  local owner = owners[id]

  local tool_start
  if manager_preview then
    tool_start = type(msg.gate) == "string" and kind == tool_protocol.addressed(msg.gate, tool_protocol.invoke).kind
  else
    tool_start = tool_protocol.has_addressed_kind(kind, tool_protocol.invoke) or kind == tool_protocol.invoke.kind
  end
  local manager_start = manager_preview and kind == provider_protocol.invoke_requested.kind
  local manager_event = manager_preview and kind == provider_protocol.event.kind
  if manager_start or tool_start or (not manager_preview and kind:match("%.completion%.request$")) then
    local envelope_id = msg.request_id or msg.id
    -- A gate-private transport envelope keeps the public capability ID in its
    -- provenance but substitutes its own message ID. Project only the public
    -- envelope; transport correlation is not another user-visible call.
    if type(id) ~= "string" or (type(msg.invocation) == "table"
        and type(msg.invocation.capability_id) == "string"
        and envelope_id ~= id) then return state end
    owner = owner_from_invocation(state, msg)
    if owner then
      local admitted
      state, admitted = mark_capability_phase(state, id, "start")
      if not admitted then return state end
      local next_owners = copy_map(owners)
      next_owners[id] = owner
      state = shallow_merge(state, { capability_owners = next_owners })
      if tool_start then
        state = append_stream(state, owner.run_id, owner.actor_id, "capability",
          { kind = "tool_call", value = { id = id, name = msg.name or msg.tool,
            arguments = msg.args or msg.arguments } }, now_ms,
          { batch_id = owner.batch_id, capability_id = id })
      end
    end
    return state
  end

  if not owner then return state end
  if manager_event or (not manager_preview and kind:match("%.completion%.event$")) then
    local event = msg.event
    if event == "text_delta" and type(msg.text) == "string" then
      return append_stream(state, owner.run_id, owner.actor_id, "provider",
        { kind = "assistant", text = msg.text }, now_ms)
    elseif event == "reasoning_delta" and type(msg.text) == "string" then
      return append_stream(state, owner.run_id, owner.actor_id, "provider",
        { kind = "reasoning", text = msg.text }, now_ms)
    elseif event == "tool_call" then
      return append_stream(state, owner.run_id, owner.actor_id, "provider",
        { kind = "tool_call", value = { id = msg.id, name = msg.name,
          arguments = msg.arguments } }, now_ms)
    end
  elseif kind == tool_protocol.stream.kind then
    return append_stream(state, owner.run_id, owner.actor_id, "capability",
      { kind = msg.stream or msg.channel or "stdout", text = msg.text or msg.delta or "" }, now_ms,
      { batch_id = owner.batch_id, capability_id = id })
  elseif kind == tool_protocol.result.kind
      or (not manager_preview and tool_protocol.has_addressed_kind(kind, tool_protocol.result)) then
    local admitted
    state, admitted = mark_capability_phase(state, id, "terminal")
    if not admitted then return state end
    local failed = present(msg.error)
    local result = { id = id, name = owner.name }
    if failed then result.error = msg.error
    else result.output = present(msg.result) and msg.result or msg.output end
    return append_stream(state, owner.run_id, owner.actor_id, "capability",
      { kind = failed and "error" or "tool_result", value = result }, now_ms,
      { batch_id = owner.batch_id, capability_id = id })
  end
  return state
end

function M.node(state, run_id, actor_id)
  return (((state.node_previews or {})[run_id] or {})[actor_id])
end

function M.latest_tool_batch(state, run_id, actor_id)
  local node = M.node(state, run_id, actor_id)
  if not node then return {} end
  local calls, related = {}, {}
  for _, item in ipairs((node.streams or {}).capability or {}) do
    if item.batch_id == node.latest_tool_batch then
      local value = item.value
      if type(value) == "table" and value.kind == "tool_call" then
        calls[#calls + 1] = item
      elseif item.capability_id ~= nil then
        local values = related[item.capability_id] or {}
        values[#values + 1] = item
        related[item.capability_id] = values
      end
    end
  end
  local items = {}
  for _, call in ipairs(calls) do
    items[#items + 1] = { actor_id = actor_id, binding = "capability", item = call }
    for _, item in ipairs(related[call.capability_id] or {}) do
      items[#items + 1] = { actor_id = actor_id, binding = "capability", item = item }
    end
  end
  return items
end

function M.run_failure(state, run_id, msg, now_ms)
  if type(run_id) ~= "string" then return state end
  local nodes = (state.node_previews or {})[run_id] or {}
  local actor_id = type(msg.from) == "string" and msg.from or nil
  if not actor_id or not nodes[actor_id] then return state end
  return put_node(state, run_id, actor_id, function(prev)
    local node = copy_map(prev)
    node.terminal_failure = {
      value = msg.error or msg.failure or "Run failed",
      from = actor_id,
      failure = msg.failure,
      at_ms = now_ms,
      provenance = graph_protocol.run_failed.kind,
    }
    return node
  end)
end

function M.group_members(state, run_id, group)
  local members = {}
  for actor_id in pairs((state.node_previews or {})[run_id] or {}) do
    if actor_id == group or actor_id:sub(1, #group + 1) == group .. "." then
      members[#members + 1] = actor_id
    end
  end
  table.sort(members)
  return members
end

function M.agent_result(state, run_id, group)
  local nodes = (state.node_previews or {})[run_id] or {}
  local typed
  for _, suffix in ipairs({ ".llm", ".structured-output" }) do
    local node = nodes[group .. suffix]
    local fact = node and node.output_facts and node.output_facts.last
    if fact and fact.wire == "nefor.agent.Result" then typed = fact end
  end
  if typed then return typed end
  for _, actor_id in ipairs(M.group_members(state, run_id, group)) do
    local failure = nodes[actor_id] and nodes[actor_id].terminal_failure
    if failure then return failure end
  end
  return nil
end

function M.active_elapsed_ms(node, now_ms)
  if type(node) ~= "table" or node.started_at_ms == nil then return nil end
  local elapsed = node.active_ms or 0
  if node.status == "working" or node.status == "running" then
    elapsed = elapsed + now_ms - (node.activation_started_at_ms or now_ms)
  end
  return elapsed
end

local function prompt_from_value(value)
  if type(value) ~= "table" then return nil end
  for _, candidate in ipairs(value.messages or {}) do
    if type(candidate) == "table" and candidate.role == "user" then
      local content = candidate.content
      if type(content) == "table" then
        local nested = content.value
        if type(nested) == "table" and type(nested.prompt) == "string"
            and nested.prompt ~= "" then return nested.prompt end
        if type(content.prompt) == "string" and content.prompt ~= "" then
          return content.prompt
        end
      end
    end
  end
  local nested = value.value
  if type(nested) == "table" then
    local content = nested.content
    if type(content) == "table" and type(content.prompt) == "string"
        and content.prompt ~= "" then return content.prompt end
    if type(nested.prompt) == "string" and nested.prompt ~= "" then
      return nested.prompt
    end
  end
  return nil
end

local function assignment_from_system(system)
  if type(system) ~= "string" then return nil end
  local divider, cursor, boundary = "\n\n---\n\n", 1, nil
  while true do
    local found = system:find(divider, cursor, true)
    if not found then break end
    boundary, cursor = found, found + #divider
  end
  if not boundary then return nil end
  local assignment = system:sub(boundary + #divider):match("^%s*(.-)%s*$")
  if assignment == "" or assignment:match("^# Runtime Context") then return nil end
  return assignment
end

-- Logical standard-library agents expand into entry/llm/run-tool/tool-result
-- actors. Return their original delegated task without treating arbitrary MAG
-- nodes as agents.
function M.agent_assignment(state, run_id, group)
  local nodes = (state.node_previews or {})[run_id] or {}
  local llm = nodes[group .. ".llm"]
  if not llm then return false, nil end
  local assignment = assignment_from_system((llm.params or {}).system)
  if assignment then return true, assignment end
  local entry = nodes[group .. ".entry"]
  if entry then
    for _, value in pairs(entry.outputs or {}) do
      local prompt = prompt_from_value(value)
      if prompt then return true, prompt end
    end
  end
  return true, nil
end

function M.merged(state, run_id, predicate)
  local items, last_ms, last_kind = {}, nil, nil
  for actor_id, node in pairs((state.node_previews or {})[run_id] or {}) do
    if not predicate or predicate(actor_id) then
      for binding, values in pairs(node.streams or {}) do
        for _, item in ipairs(values) do
          items[#items + 1] = { actor_id = actor_id, binding = binding, item = item }
        end
      end
      if node.last_activity_ms and (not last_ms or node.last_activity_ms > last_ms) then
        last_ms, last_kind = node.last_activity_ms, node.last_activity_kind
      end
    end
  end
  table.sort(items, function(a, b)
    local x, y = a.item.seq or math.huge, b.item.seq or math.huge
    if x ~= y then return x < y end
    local ax, ay = a.item.at_ms or 0, b.item.at_ms or 0
    if ax ~= ay then return ax < ay end
    return a.actor_id < b.actor_id
  end)
  return items, last_ms, last_kind
end

function M.prune(state, runs)
  local all, arrivals, firings, changed = {}, {}, {}, false
  for run_id, value in pairs(state.node_previews or {}) do
    if (runs or {})[run_id] then
      all[run_id], arrivals[run_id] = value, (state.mag_arrivals or {})[run_id]
      firings[run_id] = (state.mag_firings or {})[run_id]
    else changed = true end
  end
  if not changed then return state end
  local scopes = {}
  for scope, run_id in pairs(state.scope_to_run or {}) do if (runs or {})[run_id] then scopes[scope] = run_id end end
  local owners = {}
  for id, owner in pairs(state.capability_owners or {}) do
    if (runs or {})[owner.run_id] then owners[id] = owner end
  end
  local phases = {}
  for id, value in pairs(state.capability_phases or {}) do
    if owners[id] then phases[id] = value end
  end
  return shallow_merge(state, { node_previews = all, mag_arrivals = arrivals, mag_firings = firings,
    scope_to_run = scopes, capability_owners = owners, capability_phases = phases })
end

return M
