-- What is known of a workflow beyond the sidebar: what each actor received, produced and
-- called. It is kept with the records of runs.lua, for the inspector to show:
--
--   run.arrivals[id]      everything that was sent from one actor to another
--   run.firings[id]       what an actor worked on in one activation: { { arrival_id } … }
--   run.capabilities[id]  the calls of models and tools, and who made them
--   node.inputs, node.outputs, node.last_output    the last arrivals, by their wire
--   node.gave_nothing     whether its last firing has led to no output, or not yet
--   node.streams          what the actor did, by where it is known from: lists of
--                         { value = { kind, text or value }, seq, capability_id, batch_id }
local tool_protocol = require("nefor.tool_protocol")
local provider_protocol = require("nefor.provider_protocol")
local common = require("frontend.chat.common")
local runs = require("frontend.chat.runs")
local with = common.with

local M = { STALE_MS = 30000 }

local function update_node(state, run_id, actor_id, change)
  return runs.update(state, run_id, function(run)
    local node = run.nodes[actor_id]
    return node and { nodes = with(run.nodes, { [actor_id] = with(node, change(node)) }) }
  end)
end

-- === What an actor works on ===

function M.firing(state, msg, now_ms)
  state = runs.update(state, msg.run_id, function(run)
    return { firings = with(run.firings, { [msg.firing_id] = msg.arrivals }) }
  end)
  return update_node(state, msg.run_id, msg.id, function(node)
    local inputs = with(node.inputs, {})
    for _, ref in ipairs(msg.arrivals) do
      local arrival = state.runs[msg.run_id].arrivals[ref.arrival_id]
      if arrival then inputs[arrival.wire] = arrival end
    end
    -- Results may come after a newer firing, so only this message says which is the last.
    return {
      inputs = inputs, latest_firing = msg.firing_id, gave_nothing = true,
      last_activity_ms = now_ms, last_activity_kind = "firing",
    }
  end)
end

-- What the actors of a run did and sent each other so far is of no interest any more.
function M.forget_activity(state, run_id)
  return runs.update(state, run_id, function(run)
    local nodes = {}
    for id, node in pairs(run.nodes) do
      nodes[id] = with(node, { streams = {}, inputs = {}, outputs = {}, last_output = common.NONE,
        gave_nothing = common.NONE })
    end
    return { nodes = nodes, arrivals = {}, firings = {}, capabilities = {}, group_activity = {} }
  end)
end

-- === What an actor does ===

-- Pieces of text that follow each other are one text.
local JOINED = { reasoning = true, assistant = true, stdout = true, stderr = true }

-- `source` is where this is known from, and `call` the tool call it belongs to, if any.
local function did(state, run_id, actor_id, source, value, now_ms, call)
  call = call or {}
  return runs.update(state, run_id, function(run)
    local node = run.nodes[actor_id]
    if not node then return nil end
    local items = { table.unpack(node.streams[source] or {}) }
    local last = items[#items]
    if last and JOINED[value.kind] and last.value.kind == value.kind
        and last.capability_id == call.id and last.batch_id == call.batch_id then
      items[#items] = with(last, { value = { kind = value.kind, text = last.value.text .. value.text } })
    else
      items[#items + 1] = {
        value = value, seq = run.activity_seq + 1, actor_id = actor_id,
        capability_id = call.id, batch_id = call.batch_id,
      }
    end
    local changed = with(node, {
      streams = with(node.streams, { [source] = items }),
      last_activity_ms = now_ms, last_activity_kind = source,
    })
    return { activity_seq = run.activity_seq + 1, nodes = with(run.nodes, { [actor_id] = changed }) }
  end)
end

-- What a model reads of the results of its calls. The nudges node of its agent sends them on, all
-- of one answer together, and the inspector shows them with the tools.
local function results_read(state, msg, now_ms)
  local run = state.runs[msg.run_id]
  if not run or msg.wire ~= "nefor.nudges.Out" then return state end
  local tools = msg.from:gsub("nudges$", "tools")
  local node = run.nodes[tools]
  for _, message in ipairs(msg.value.value.messages) do
    if message.role == "tool" then
      local kind = message.failed and "error" or "tool_result"
      local result = { id = message.tool_call_id, name = message.tool_name,
        [message.failed and "error" or "output"] = message.content }
      state = did(state, msg.run_id, tools, "capability", { kind = kind, value = result }, now_ms,
        { batch_id = node.latest_firing })
    end
  end
  return state
end

function M.arrival(state, msg, now_ms)
  local arrival = with(msg, { at_ms = now_ms })
  state = runs.update(state, msg.run_id, function(run)
    return { arrivals = with(run.arrivals, { [msg.arrival_id] = arrival }) }
  end)
  state = results_read(state, msg, now_ms)
  return update_node(state, msg.run_id, msg.from, function(node)
    return {
      outputs = with(node.outputs, { [msg.wire] = arrival }), last_output = arrival, gave_nothing = false,
      last_activity_ms = now_ms, last_activity_kind = "output",
    }
  end)
end

-- Remembers who asked for something, to know whose the answers are. Nothing when it wasn't an
-- actor of a workflow that is shown.
local function asked(state, msg)
  local id, invocation = msg.request_id or msg.id, msg.invocation
  local run = state.runs[invocation.run_id]
  local node = run and run.nodes[invocation.actor_id]
  if not node then return state end
  local slot = invocation.tool_slot
  local call = {
    id = id, name = msg.name, run_id = run.run_id, actor_id = invocation.actor_id,
    tool_slot = slot, batch_id = slot and slot.firing_id or node.latest_firing,
    compacts = msg.kind == provider_protocol.compact.kind,
    -- The calls of a model. What came of them is shown once the model reads it.
    of_model = M.factory_kind(node) == "tools",
  }
  return runs.update(state, run.run_id, function()
    return { capabilities = with(run.capabilities, { [id] = call }) }
  end), call
end

-- An actor asks a model or calls a tool. Only calls made by the actors of a workflow come here
-- (frontend/inspector_feed.lua).
function M.call_started(state, msg, now_ms)
  local call
  state, call = asked(state, msg)
  -- What a model is asked isn't shown, only what it answers.
  if not call or msg.kind == provider_protocol.generate.kind then return state end
  return did(state, call.run_id, call.actor_id, "capability",
    { kind = "tool_call", value = { id = call.id, name = msg.name, arguments = msg.args } }, now_ms, call)
end

local function compaction(state, call, text, now_ms)
  return did(state, call.run_id, call.actor_id, "provider", { kind = "compaction", text = text }, now_ms)
end

function M.compaction_started(state, msg, now_ms)
  local call
  state, call = asked(state, msg)
  return call and compaction(state, call, "Compacting the conversation…", now_ms) or state
end

local function find_call(state, id)
  for _, run in pairs(state.runs) do
    if run.capabilities[id] then return run.capabilities[id] end
  end
end

function M.provider_event(state, msg, now_ms)
  local call = find_call(state, msg.request_id)
  if not call then return state end
  if msg.event == "compacted" then return compaction(state, call, "The conversation was compacted.", now_ms) end
  if msg.event == "failed" then
    -- The next actor gets why the model gave no answer, and shows it.
    if not call.compacts then return state end
    return compaction(state, call, "The conversation was not compacted: " .. msg.error.message, now_ms)
  end
  local value
  if msg.event == "text_delta" then value = { kind = "assistant", text = msg.text }
  elseif msg.event == "reasoning_delta" then value = { kind = "reasoning", text = msg.text }
  elseif msg.event == "tool_call" then
    value = { kind = "tool_call", value = { id = msg.id, name = msg.name, arguments = msg.arguments } }
  else return state end
  return did(state, call.run_id, call.actor_id, "provider", value, now_ms)
end

function M.tool_event(state, msg, now_ms)
  local call = find_call(state, msg.id)
  if not call then return state end
  local value
  if msg.kind == tool_protocol.stream.kind then
    value = { kind = msg.stream, text = msg.text }
  elseif call.of_model then
    local started = type(msg.output) == "table" and msg.output.run_id or nil
    return runs.update(state, call.run_id, function(run)
      return { capabilities = with(run.capabilities, { [call.id] = with(call, { started_run = started }) }) }
    end)
  elseif msg.error ~= nil then
    value = { kind = "error", value = { id = call.id, name = call.name, error = msg.error } }
  else
    value = { kind = "tool_result", value = { id = call.id, name = call.name, output = msg.output } }
  end
  return did(state, call.run_id, call.actor_id, "capability", value, now_ms, call)
end

-- Everything the `selected` actors did in the order it happened, and when and what the last
-- of it was.
function M.activity(run, selected)
  local items, last_ms, last_kind = {}, nil, nil
  for actor_id, node in pairs(run.nodes) do
    if selected[actor_id] then
      for _, stream in pairs(node.streams) do table.move(stream, 1, #stream, #items + 1, items) end
      if not last_ms or node.last_activity_ms > last_ms then
        last_ms, last_kind = node.last_activity_ms, node.last_activity_kind
      end
    end
  end
  table.sort(items, function(a, b) return a.seq < b.seq end)
  return items, last_ms, last_kind
end

-- The calls of a tools node's latest firing, each followed by what it produced. What a model reads
-- of them comes after all of them.
function M.latest_tool_batch(node)
  local items, stream = {}, node.streams.capability or {}
  for _, call in ipairs(stream) do
    if call.batch_id == node.latest_firing and call.value.kind == "tool_call" then
      for _, item in ipairs(stream) do
        if item.capability_id == call.capability_id then items[#items + 1] = item end
      end
    end
  end
  for _, item in ipairs(stream) do
    if not item.capability_id and item.batch_id == node.latest_firing then items[#items + 1] = item end
  end
  return items
end

-- === Nodes ===

function M.factory_kind(node)
  return (node.factory:gsub("^nefor%.factory%.", ""))
end

-- What a source holds. Once it has sent it on, that is what it sent.
function M.source_content(node, actor_id)
  return node.last_output or {
    value = node.params.value,
    semantic_type_id = node.params.value_type,
    constructor_id = node.params.value_type,
    wire = "nefor.graph.Value",
    from = actor_id,
    provenance = "authored source value",
  }
end

-- Whether an agent among these actors has answered but isn't done, because a workflow it
-- started still runs: its nudges node passed on neither the answer nor more work. The lead's
-- doesn't wait for workflows.
function M.waits(run, actor_ids)
  local waits = false
  for _, actor_id in ipairs(actor_ids) do
    local node = run.nodes[actor_id]
    if node and node.status == "working" then return false end
    if node and node.params.waits_for_workflows then waits = waits or node.gave_nothing end
  end
  return waits and not run.completed_at_ms
end

-- The workflows started by these actors' calls that are still running.
function M.started_runs(state, run, actor_ids)
  local started, is_one = {}, {}
  for _, actor_id in ipairs(actor_ids) do is_one[actor_id] = true end
  for _, id in ipairs(common.sorted_keys(run.capabilities)) do
    local call = run.capabilities[id]
    local other = is_one[call.actor_id] and state.runs[call.started_run]
    if other and not other.completed_at_ms then started[#started + 1] = other end
  end
  return started
end

-- === Agents ===
--
-- An agent is several actors whose names begin with its own (`group`): agent.task says what
-- agent.llm is asked, agent.nudges how its turn ended, and so on (plugins/mag/lib/nefor/agent.mag).

local ENDED = { ["nefor.nudges.Final"] = true, ["nefor.nudges.Failed"] = true, ["nefor.nudges.Cancelled"] = true }

-- What the agent answered, or why the workflow ended before it did.
function M.agent_result(run, group)
  local check, nudges = run.nodes[group .. ".check"], run.nodes[group .. ".nudges"]
  local checked = check and check.last_output
  if checked and checked.value.value.constructor == "Right" then
    return with(checked, { value = checked.value.value.value })
  end
  local last = nudges and nudges.last_output
  if last and not check and ENDED[last.wire] then return with(last, { value = last.value.value }) end
  local failure = run.failure
  if failure and (failure.from == group or failure.from:sub(1, #group + 1) == group .. ".") then return failure end
end

-- What the agent was told to do.
function M.agent_assignment(run, group)
  local task = run.nodes[group .. ".task"]
  local told = task and task.outputs["nefor.task.Out"]
  return told and with(told, { value = told.value.value })
end

return M
