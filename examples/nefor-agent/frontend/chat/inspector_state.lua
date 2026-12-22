-- What the frontend knows about MAG runs beyond the sidebar: what each actor
-- received, produced and called. It adds this to the node records run_panel
-- keeps in `state.runs[run_id].nodes[actor_id]`, for the inspector to show.
-- Arrivals, firings and capability calls live on the run, so everything about
-- a run goes away with it.
local tool_protocol = require("nefor.tool_protocol")
local provider_protocol = require("nefor.provider_protocol")
local common = require("frontend.chat.common")
local shallow_merge = common.shallow_merge

local M = { STALE_MS = 30000 }

-- `change` returns the fields to replace, or nil to leave the run as it is.
function M.update_run(state, run_id, change)
  local run = state.runs[run_id]
  local patch = run and change(run)
  if not patch then return state end
  return shallow_merge(state, { runs = shallow_merge(state.runs, { [run_id] = shallow_merge(run, patch) }) })
end

local function update_node(state, run_id, actor_id, change)
  return M.update_run(state, run_id, function(run)
    local node = run.nodes[actor_id]
    return node and { nodes = shallow_merge(run.nodes, { [actor_id] = shallow_merge(node, change(node)) }) }
  end)
end

local JOINED = { reasoning = true, assistant = true, stdout = true, stderr = true }

local function append_stream(state, run_id, actor_id, binding, value, now_ms, call)
  call = call or {}
  return M.update_run(state, run_id, function(run)
    local node = run.nodes[actor_id]
    if not node then return nil end
    local items = shallow_merge(node.streams[binding])
    local last = items[#items]
    if last and JOINED[value.kind] and last.value.kind == value.kind
        and last.capability_id == call.id and last.batch_id == call.batch_id then
      local text = last.value.text .. value.text
      items[#items] = shallow_merge(last, { value = shallow_merge(last.value, { text = text }), at_ms = now_ms })
    else
      items[#items + 1] = { value = value, seq = run.activity_seq + 1, at_ms = now_ms, actor_id = actor_id,
        capability_id = call.id, batch_id = call.batch_id }
    end
    return { activity_seq = run.activity_seq + 1, nodes = shallow_merge(run.nodes, {
      [actor_id] = shallow_merge(node, { streams = shallow_merge(node.streams, { [binding] = items }),
        last_activity_ms = now_ms, last_activity_kind = binding }),
    }) }
  end)
end

function M.factory_kind(node)
  return (tostring(node.factory or ""):gsub("^nefor%.factory%.", ""))
end

-- The inspector's part of a node record when its actor is spawned.
function M.spawned(msg)
  local spec = msg.spec or {}
  local params = spec.params or {}
  local node = { factory = msg.factory, params = params, streams = {}, inputs = {}, outputs = {} }
  if M.factory_kind(node) == "source" then
    node.last_output = {
      value = params.value,
      semantic_type_id = params.value_type,
      semantic_type = spec.semantic_type or spec.output_type,
      constructor_id = params.value_type,
      wire = "nefor.graph.Value",
      from = msg.id,
      provenance = "authored source value",
    }
  end
  return node
end

-- A provider round records its calls before releasing ToolCalls. Bind the
-- conversation to that arrival, not to a reusable provider call id.
function M.record_call(state, event)
  if event.kind ~= "tool_call_completed" then return state end
  return update_node(state, event.run_id, event.actor_id, function(node)
    return { call_conversation = M.factory_kind(node) == "provider-round" and event.conversation_id or nil }
  end)
end

function M.arrival(state, msg, now_ms)
  if msg.wire == "round.Output" then
    local source, output = M.node(state, msg.run_id, msg.from), msg.value.value
    if source and source.call_conversation and output.constructor == "ToolCalls" then
      local refs = {}
      for i, call in ipairs(output.value.calls) do
        refs[i] = { index = i, conversation_id = source.call_conversation, tool_call_id = call.id }
      end
      msg = shallow_merge(msg, { control_metadata = { tool_result_refs = refs } })
    end
  end
  local arrival = shallow_merge(msg, { at_ms = now_ms })
  state = M.update_run(state, msg.run_id, function(run)
    return { arrivals = shallow_merge(run.arrivals, { [msg.arrival_id] = arrival }) }
  end)
  return update_node(state, msg.run_id, msg.from, function(node)
    return { outputs = shallow_merge(node.outputs, { [msg.wire] = arrival }),
      last_output = arrival, last_activity_ms = now_ms, last_activity_kind = "output" }
  end)
end

function M.firing(state, msg, now_ms)
  state = M.update_run(state, msg.run_id, function(run)
    return { firings = shallow_merge(run.firings, { [msg.firing_id] = msg.arrivals }) }
  end)
  return update_node(state, msg.run_id, msg.id, function(node)
    local inputs = shallow_merge(node.inputs)
    for _, ref in ipairs(msg.arrivals) do
      local arrival = state.runs[msg.run_id].arrivals[ref.arrival_id]
      if arrival then inputs[arrival.wire] = arrival end
    end
    -- Results may arrive after a newer firing, so only this event selects a batch.
    return { inputs = inputs, latest_firing = msg.firing_id,
      last_activity_ms = now_ms, last_activity_kind = "firing" }
  end)
end

function M.diagnostic(state, msg, now_ms)
  local d = msg.diagnostic
  -- The producer or rejecting consumer records this only for slots known not to have
  -- entered model context. The reason explains the disposition, not its meaning.
  if d.kind == "unused_tool_results" then
    return update_node(state, msg.run_id, msg.from, function(node)
      local unused = node.unused_tool_results or {}
      local slots = shallow_merge(unused[d.firing_id])
      for _, slot in ipairs(d.slots or {}) do
        slots[slot.index] = { disposition = "never_model_facing", tool_call_id = slot.id,
          status = slot.status, reason = d.reason }
      end
      return { unused_tool_results = shallow_merge(unused, { [d.firing_id] = slots }) }
    end)
  end
  return append_stream(state, msg.run_id, msg.from, "diagnostic",
    { kind = "diagnostic", value = d }, now_ms)
end

function M.result_key(ref)
  local function part(id) return #id .. ":" .. id end
  if ref.disposition == "never_model_facing" then return nil end
  return part(ref.run_id) .. part(ref.firing_id) .. part(tostring(ref.index))
    .. part(ref.conversation_id) .. ref.tool_call_id
end

function M.tool_result_ref(state, run_id, firing_id, index, actor_id)
  local node = M.node(state, run_id, actor_id)
  local unused = node and (node.unused_tool_results or {})[firing_id]
  local slot = unused and unused[index]
  if slot then return slot end
  local run = state.runs[run_id]
  for _, input in ipairs(run and run.firings[firing_id] or {}) do
    local arrival = run.arrivals[input.arrival_id]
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

-- The slots of a tool batch, wherever its handle travels.
function M.result_slots(state, run_id, arrival_id)
  local run = state.runs[run_id]
  local arrival = run.arrivals[arrival_id]
  if not arrival or type(arrival.value) ~= "table" then return nil end
  local payload = type(arrival.value.value) == "table" and arrival.value.value or arrival.value
  local firing_id, slots, executor
  if arrival.wire == "nefor.nudges.Decision" then payload = payload[2] end
  if arrival.wire == "nefor.nudges.Decision" or arrival.wire == "nefor.nudges.Dispatch" then
    if not payload or payload.constructor ~= "Send" or payload.value.constructor ~= "Resume" then return nil end
    payload = payload.value.value.feedback
    firing_id, slots, executor = payload.firing_id, payload.results, payload.executor
  elseif arrival.wire == "generic-tool.ToolHandle" then
    firing_id, slots, executor = payload.firing_id, payload.results, payload.executor
  end
  if not firing_id or type(slots) ~= "table" then return nil end
  local refs = {}
  for index in ipairs(slots) do refs[index] = M.tool_result_ref(state, run_id, firing_id, index, executor) end
  if next(refs) then return slots, refs end
end

function M.capability(state, id)
  for _, run in pairs(state.runs) do
    local call = id and run.capabilities[id]
    if call then return call end
  end
end

-- inspector_feed admits only calls a run's own actors make: each starts once,
-- streams, and settles at most once.
function M.call_started(state, msg, now_ms)
  local id, invocation = msg.request_id or msg.id, msg.invocation
  local node = M.node(state, invocation.run_id, invocation.actor_id)
  if not node then return state end
  local slot = invocation.tool_slot
  local call = { id = id, run_id = invocation.run_id, actor_id = invocation.actor_id,
    name = msg.name, tool_slot = slot, batch_id = slot and slot.firing_id or node.latest_firing }
  state = M.update_run(state, call.run_id, function(run)
    return { capabilities = shallow_merge(run.capabilities, { [id] = call }) }
  end)
  -- A provider call shows its deltas, not the request.
  if msg.kind == provider_protocol.invoke_requested.kind then return state end
  return append_stream(state, call.run_id, call.actor_id, "capability",
    { kind = "tool_call", value = { id = id, name = msg.name, arguments = msg.args } }, now_ms, call)
end

function M.provider_event(state, msg, now_ms)
  local call = M.capability(state, msg.request_id)
  if not call then return state end
  local value
  if msg.event == "text_delta" then value = { kind = "assistant", text = msg.text }
  elseif msg.event == "reasoning_delta" then value = { kind = "reasoning", text = msg.text }
  else value = { kind = "tool_call", value = { id = msg.id, name = msg.name, arguments = msg.arguments } } end
  return append_stream(state, call.run_id, call.actor_id, "provider", value, now_ms)
end

function M.tool_event(state, msg, now_ms)
  local call = M.capability(state, msg.id)
  if not call then return state end
  local value
  if msg.kind == tool_protocol.stream.kind then value = { kind = msg.stream, text = msg.text }
  elseif msg.error ~= nil then value = { kind = "error", value = { id = call.id, name = call.name, error = msg.error } }
  else
    local output = msg.result
    if output == nil then output = msg.output end
    value = { kind = "tool_result", value = { id = call.id, name = call.name, output = output } }
  end
  return append_stream(state, call.run_id, call.actor_id, "capability", value, now_ms, call)
end

function M.node(state, run_id, actor_id)
  local run = state.runs[run_id]
  return run and run.nodes[actor_id]
end

-- Whether an agent among these actors has answered but isn't done, because a
-- workflow it started still runs: its inbox passed on neither the answer nor
-- more work.
function M.waits(run, actor_ids)
  local waits = false
  for _, actor_id in ipairs(actor_ids) do
    local node = run.nodes[actor_id]
    if node and node.status == "working" then return false end
    local decision = node and node.outputs["nefor.nudges.Decision"]
    if decision then
      local answer, work = table.unpack(decision.value.value)
      waits = waits or (answer.constructor == "Pending" and work.constructor == "Held")
    end
  end
  return waits and not run.completed_at_ms
end

-- The workflows started by these actors' calls that are still running.
function M.started_runs(state, run, actor_ids)
  local started = {}
  for _, actor_id in ipairs(actor_ids) do
    local node = run.nodes[actor_id]
    for _, item in ipairs(node and node.streams.capability or {}) do
      local output = item.value.kind == "tool_result" and item.value.value.output
      local other = type(output) == "table" and state.runs[output.run_id]
      if other and not other.completed_at_ms then started[#started + 1] = other end
    end
  end
  return started
end

-- The calls of a tool node's latest firing, each followed by what it produced.
function M.latest_tool_batch(node)
  local items, stream = {}, node.streams.capability or {}
  for _, call in ipairs(stream) do
    if call.batch_id == node.latest_firing and call.value.kind == "tool_call" then
      for _, item in ipairs(stream) do
        if item.capability_id == call.capability_id then items[#items + 1] = item end
      end
    end
  end
  return items
end

-- What a logical agent answered, or the failure that ended its run first.
function M.agent_result(state, run_id, group)
  local run = state.runs[run_id]
  for _, suffix in ipairs({ ".structured-output", ".llm" }) do
    local node = run.nodes[group .. suffix]
    local output = node and node.last_output
    if output and output.wire == "nefor.agent.Result" then return output end
  end
  local failure = run.failure
  if failure and (failure.from == group or failure.from:sub(1, #group + 1) == group .. ".") then return failure end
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

-- Logical standard-library agents expand into entry/llm/inbox/run-tool
-- actors. Return their original delegated task without treating arbitrary MAG
-- nodes as agents.
function M.agent_assignment(state, run_id, group)
  local llm = M.node(state, run_id, group .. ".llm")
  if not llm then return false, nil end
  local assignment = assignment_from_system(llm.params.system)
  if assignment then return true, assignment end
  local entry = M.node(state, run_id, group .. ".entry")
  for _, output in pairs(entry and entry.outputs or {}) do
    local prompt = prompt_from_value(output.value)
    if prompt then return true, prompt end
  end
  return true, nil
end

-- The activity of the `selected` actors (all of them when nil) in the order it
-- happened, and when and what the last of it was.
function M.merged(state, run_id, selected)
  local items, last_ms, last_kind = {}, nil, nil
  local run = state.runs[run_id]
  for actor_id, node in pairs(run and run.nodes or {}) do
    if not selected or selected[actor_id] then
      for _, stream in pairs(node.streams) do
        for _, item in ipairs(stream) do items[#items + 1] = item end
      end
      if not last_ms or node.last_activity_ms > last_ms then
        last_ms, last_kind = node.last_activity_ms, node.last_activity_kind
      end
    end
  end
  table.sort(items, function(a, b) return a.seq < b.seq end)
  return items, last_ms, last_kind
end

return M
