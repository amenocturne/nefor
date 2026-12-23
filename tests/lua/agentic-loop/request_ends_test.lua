-- Every request ends, and ends once, whatever happens and in whatever order.
--
-- Each case is a script of random events: prompts, nudges, stops, workflow
-- results, compactions, model changes, rewinds, provider failures, MAG refusing
-- an input or dying, and messages that a config's own actor could get wrong. The
-- loop runs with the real conversation manager and the real model node of the
-- lead. The bus, the provider, the tools and the graph around the node are
-- played here, each at its own pace. Then everything that is still open is let
-- run out, and each prompt must have had exactly one end.
--
-- A failure names its seed, and the same seed makes the same script.

local json = nefor.json
local model_node = require("nodes.model_turn")
local manager = require("libs.conversation-manager.runtime")
local loop_factory = require("libs.agentic-loop")
nefor.opaque_id = require("core.envelope").uuid_lite

local CASES = 100

-- Our own generator: the libraries draw IDs from math.random.
local function dice(seed)
  local state = seed * 2654435761 % 4294967296
  return function(sides)
    state = (state * 1103515245 + 12345) % 4294967296
    return (state >> 12) % sides + 1
  end
end

local function play(seed, saved)
  local roll = dice(seed)
  local log, read = {}, 0 -- the bus, and how much of it everyone has read
  local session_id = nil
  local graph = { inbox = {}, last_input = 0 } -- MAG, as far as the lead uses it
  local asked, compactions, batches, runs, acks = {}, {}, {}, {}, {}
  local prompts, ends, serial = {}, {}, 0
  local protocol = require("nefor.agentic_loop_protocol")
  local current = {}
  local loop, reader, node

  local function id(prefix)
    serial = serial + 1
    return prefix .. serial
  end
  local function send(from, body, target)
    nefor.engine.send(json.encode { type = "event", from = from, body = body }, target)
  end
  nefor.engine.send = function(payload, target)
    local message = json.decode(payload)
    log[#log + 1] = { payload = payload, target = target, body = message.body }
    if message.body.kind == "agentic_loop.request_completed" then
      ends[message.body.request_id] = (ends[message.body.request_id] or 0) + 1
    end
  end

  loop = assert(loop_factory.new {
    provider = "p1", model = "m1", system = roll(4) > 1 and "Be good." or nil,
    login_message = "Log in.", sessions_root = "/sessions",
    current_session_id = function() return session_id end,
    resume_id = saved and "opening" or nil,
    resolve_model_snapshot = function(selection)
      if graph.no_model then return nil, "This model is gone" end
      selection.compaction_policy = { kind = "Disabled" }
      selection.profiles = { current = { provider = selection.provider, model = selection.model,
        compaction_policy = { kind = "Disabled" } } }
      return selection
    end,
    lead_program = { source_dir = "/example", entry = "lead.mag" },
  })
  reader = manager.build { read_imported = saved ~= nil, resume_id = saved and "opening" or nil }
  node = model_node.new(function(body) send("lead", body) end, { read = true })

  -- === The lead's graph around its model node ===

  local function fire(firing_id, input)
    node { kind = "mag.model_turn", run_id = graph.run_id, node_id = "model", firing_id = firing_id, input = input,
      context = { scope = "scope", session_id = session_id, principal = "lead", conversation_id = graph.conversation_id,
        model_snapshot = graph.snapshot },
      params = { root_conversation = true, live_report = true, tools = { "read" },
        model_profile = { present = true, value = "current" }, tool_approval_policy = { constructor = "Default" } } }
  end

  local function tools_done(batch)
    local results = json.mark_array({})
    for i, call in ipairs(batch.calls) do
      results[i] = { id = call.id, name = call.name,
        origin = { constructor = "Conversation", value = graph.conversation_id },
        settlement = batch.ended[i] and { constructor = "Returned", value = call.bus_id }
          or { constructor = "Interrupted", value = "interrupted by user" } }
    end
    send("test", { kind = "test.tools_done", input = { constructor = "Right", value = {
      feedback = { executor = "tools", firing_id = batch.firing_id, results = results },
      following = json.mark_array({}) } } })
  end

  local function graph_dies()
    if not graph.live then return end
    graph.live, batches = false, {}
    node { kind = "graph.node.cancel", run_id = graph.run_id, node_id = "model", reason = "retired" }
    send("mag", { kind = "mag.run_result", run_id = graph.run_id, status = "failed", error = "the graph broke" })
  end

  local to_graph = {
    ["mag.load"] = function(body)
      local failed = graph.load_fails
      graph.load_fails = nil
      send("mag", failed and { kind = "mag.error", in_reply_to = body.id, message = "does not compile" }
        or { kind = "mag.loaded", in_reply_to = body.id, hash = "sha256:lead" })
    end,
    ["mag.execute"] = function(body)
      graph.live, graph.run_id = true, body.run_id
      graph.conversation_id, graph.snapshot = body.conversation_id, body.model_snapshot
      send("mag", { kind = "mag.run_started", run_id = body.run_id })
    end,
    ["mag.host.input"] = function(body)
      local number, value = body.packet.occurrence, body.packet.value
      if not graph.live or graph.refuses or number ~= graph.last_input + 1 then
        graph.refuses = nil
        return send("mag", { kind = "mag.host.rejected", in_reply_to = body.id, run_id = body.run_id, error = "refused" })
      end
      graph.last_input = number
      -- lead.mag wires Cancel to the node's stop port.
      fire(body.id, value.constructor == "Cancel" and { constructor = "StopTurn", value = value.value } or value)
    end,
    ["mag.interrupt_run"] = function()
      if not graph.live then return end
      local running = batches
      batches = {}
      for _, batch in ipairs(running) do tools_done(batch) end
      node { kind = "graph.node.cancel", run_id = graph.run_id, node_id = "model", reason = "interrupted by user" }
    end,
    ["graph.node.done"] = function(body)
      if not graph.live then return end
      if body.error then return graph_dies() end
      local output = body.output.value
      if output.constructor == "Report" then
        send("mag", { kind = "mag.host.outcome", run_id = graph.run_id, port = "turns",
          packet = { occurrence = output.value[1], value = output.value[2] } })
      elseif output.constructor == "ToolCalls" then
        batches[#batches + 1] = { firing_id = body.firing_id, calls = output.value.calls, ended = {} }
        for _, call in ipairs(output.value.calls) do
          call.bus_id = body.firing_id .. "/" .. call.id
          send("mag", { kind = "tool-gate.tool.invoke", id = call.bus_id, name = call.name, args = call.args,
            invocation = { capability_id = call.bus_id, run_id = graph.run_id, conversation_id = graph.conversation_id } })
        end
      end
    end,
  }

  local function step_graph()
    local body = table.remove(graph.inbox, 1)
    if body then to_graph[body.kind](body) end
  end

  -- === The bus ===

  local function deliver()
    read = read + 1
    local message = log[read]
    if not message then
      read = read - 1
      return false
    end
    local function entry() return { origin = "step", target = message.target, payload = message.payload } end
    loop.receive_msg(entry())
    reader.receive_msg(entry())
    local body = message.body
    local kind, change = body.kind, body.change
    if kind == protocol.turn_requests.kind then current = body.request_ids
    elseif kind == protocol.request_failed.kind then
      for _, run in ipairs(runs) do
        for _, own in ipairs(run.request_ids) do run.stopped = run.stopped or own == body.request_id end
      end
    elseif to_graph[kind or ""] then
      graph.inbox[#graph.inbox + 1] = body
    elseif kind == "test.tools_done" then
      if graph.live then fire(id("tools-done-"), body.input) end
    elseif type(kind) == "string" then
      node(body)
    end
    if kind == "conversation.provider.invoke" then
      asked[#asked + 1] = body
    elseif kind == "conversation.provider.cancel" then
      for i, request in ipairs(asked) do
        if request.request_id == body.request_id then table.remove(asked, i) break end
      end
    elseif kind == "conversation.compaction.prepare.request" then
      send(body.provider, { kind = "conversation.compaction.prepared", request_id = body.request_id,
        provider = body.provider, outcome = { kind = "Ready", capability = { kind = "supported" } } })
    elseif kind == "conversation.projection.delta" and change.kind == "context_compaction_pending" then
      compactions[#compactions + 1] = change.compaction
    end
    return true
  end

  -- === What can happen ===

  local events = {}
  function events.time_passes()
    for _ = 1, roll(3) == 1 and 1000 or roll(6) do
      if not deliver() then break end
    end
  end
  function events.graph_works() for _ = 1, roll(4) do step_graph() end end
  function events.prompt()
    local prompt = roll(12) == 1 and prompts[1] or id("prompt")
    prompts[#prompts + 1] = prompt
    if roll(6) == 1 then return loop.submit(prompt, { submission_id = prompt }) end
    send("nefor-tui", { kind = "chat.input.submit", text = prompt, submission_id = prompt })
  end
  function events.nudge() send("nefor-tui", { kind = "chat.steer", text = roll(3) == 1 and "Hurry" or nil }) end
  function events.stop()
    if roll(4) == 1 then return send("test", { kind = "chat.interrupt_all" }) end
    send("nefor-tui", roll(4) == 1 and { kind = "chat.interrupt_all" }
      or { kind = "chat.interrupt", drop_queued = roll(2) == 1 })
  end
  function events.stop_request()
    local prompt = prompts[roll(#prompts + 1)]
    if not prompt then return send("files", protocol.capability_lost { authority = "files", message = "The process is gone" }) end
    if roll(2) == 1 then return send("test", protocol.stop_requests { request_ids = { prompt } }) end
    send("test", protocol.stop_requests { request_ids = { prompt }, error = { code = "test", message = "failed" } })
  end
  function events.provider(answer_only)
    local request = asked[1]
    if not request then return end
    local reply = { kind = "conversation.provider.event.reported", request_id = request.request_id,
      conversation_id = request.conversation_id, provider = request.provider, event = "completed" }
    local kind = answer_only and 1 or roll(7)
    if kind == 7 then
      reply.event, reply.text = "text_delta", id("text")
      return send(request.provider, reply)
    end
    table.remove(asked, 1)
    if kind <= 3 then
      reply.result = { text = id("answer"), finish_reason = "stop" }
    elseif kind == 4 then
      reply.event, reply.message, reply.error = "failed", "server overloaded", "server overloaded"
    else
      reply.result = { text = "", finish_reason = "tool_calls", tool_calls = {} }
      for i = 1, roll(2) do reply.result.tool_calls[i] = { id = id("call"), name = "read", args = {} } end
    end
    send(request.provider, reply)
  end
  function events.tool()
    local batch = batches[1]
    if not batch then return end
    local i = #batch.ended + 1
    batch.ended[i] = true
    send("tool-gate", { kind = "tool.result", id = batch.calls[i].bus_id, name = "read", output = "text" })
    if i < #batch.calls then return end
    table.remove(batches, 1)
    tools_done(batch)
  end
  function events.workflow_starts()
    local run = { id = id("run"), request_ids = roll(8) == 1 and {} or current }
    runs[#runs + 1] = run
    send("lead-workflow", protocol.workflow_started { request_ids = run.request_ids, run_id = run.id })
  end
  function events.workflow_ends()
    local run = table.remove(runs, #runs > 0 and roll(#runs) or nil)
    if not run then return end
    local failed = run.stopped or roll(4) == 1
    for _ = 1, roll(6) == 1 and 2 or 1 do
      send("lead-workflow", protocol.workflow_ended { run_id = run.id, request_ids = run.request_ids,
        for_lead = true, status = failed and "failed" or "success", output = "text", error = "failed",
        failure = failed and { status = run.stopped and "interrupted" or "error",
          error = { code = "mag_run_failed", message = "failed" } } or nil })
    end
  end
  function events.model()
    if #acks == 0 or roll(2) == 1 then
      acks[#acks + 1] = { provider = "p" .. roll(2), model = "m" .. roll(2) }
      return send("nefor-tui", { kind = "chat.model.set", provider = acks[#acks].provider, model = acks[#acks].model })
    end
    local ack = table.remove(acks, 1)
    ack.kind = roll(4) == 1 and "chat.model.set_failed" or "chat.model.set_ack"
    send(ack.provider, ack)
  end
  function events.no_model() graph.no_model = not graph.no_model end
  function events.compact() send("nefor-tui", { kind = "chat.compaction.request", trigger = "manual" }) end
  function events.compacted()
    local op = table.remove(compactions, 1)
    if not op then return end
    local reply = { request_id = op.request_id, conversation_id = op.conversation_id, epoch_id = op.epoch_id,
      history_id = op.history_id, provider = op.provider, model = op.model }
    if roll(2) == 1 then
      reply.kind, reply.error = "conversation.context.compact.failed", { code = "failed", message = "failed" }
    else
      reply.kind = "conversation.context.compact.complete"
      reply.checkpoint = { provider = op.provider, model = op.model, format = "f", artifact = { a = 1 } }
      reply.compatibility = { provider = op.provider, model = op.model, format = "f" }
    end
    send(op.provider, reply)
  end
  function events.rewind()
    local conversation = reader._internals.get(reader._internals.active_conversation_id())
    for _, message in ipairs(conversation and conversation.messages or {}) do
      if message.role == "user" then
        return send("nefor-tui", { kind = "conversation.rewind.request", request_id = id("rewind"),
          conversation_id = conversation.id, message_id = message.id, expected_head = conversation.history_head })
      end
    end
  end
  function events.graph_fails()
    local how = roll(6)
    if how == 1 then graph_dies() elseif how == 2 then graph.load_fails = true
    elseif how == 3 then
      graph.live, graph.inbox = false, {}
      send("test", protocol.mag_lost { message = "MAG is gone" })
    else graph.refuses = true end
  end
  function events.config_mistake()
    local mistakes = {
      { kind = "chat.input.submit" }, { kind = "chat.input.submit", text = { 1 } }, { kind = "chat.steer", text = 5 },
      { kind = "chat.model.set" }, { kind = "chat.model.set_ack" }, { kind = "chat.reasoning.set", effort = 3 },
      { kind = "conversation.fact.append" }, { kind = "conversation.fact.append", fact = { kind = "created" } },
      { kind = "conversation.context.request" }, { kind = "conversation.context.snapshot", found = false },
      { kind = "tool-gate.tool.invoke", id = "x", name = "read" }, { kind = "mag.error", message = "x" },
      { kind = "mag.run_result", run_id = "x", status = "failed" }, { kind = "sessions.session_start" }, {},
      { kind = "sessions.resume_done", session_id = "session", resume_id = "opening" },
    }
    send("config", mistakes[roll(#mistakes)])
  end

  -- How often each happens, compared with the others.
  local weights = { time_passes = 26, graph_works = 14, provider = 14, tool = 6, prompt = 12, nudge = 3, stop = 4,
    workflow_starts = 5, workflow_ends = 5, model = 4, compact = 2, compacted = 2, rewind = 1, stop_request = 2,
    no_model = 1, graph_fails = roll(3) == 1 and 3 or 0, config_mistake = roll(3) == 1 and 3 or 0 }
  local bag = {}
  for name, weight in pairs(weights) do for _ = 1, weight do bag[#bag + 1] = name end end
  table.sort(bag)

  for _, row in ipairs(saved or {}) do
    reader.receive_msg { origin = "step", target = row.target, payload = row.payload, historical = true }
  end
  local opens_at = saved and roll(9) or 1
  for step = 1, 20 + roll(120) do
    if step == opens_at then
      session_id = "session"
      send("sessions", { kind = "sessions.session_start", session_id = "session", producer_id = "p",
        from_resume = saved and true, resume_id = saved and "opening" })
      if saved then
        send("sessions", { kind = "sessions.resume_done", session_id = "session", producer_id = "p", resume_id = "opening" })
      end
    end
    events[bag[roll(#bag)]]()
  end

  -- Whatever is still open now runs out. The last prompts take along what waits
  -- for the person's next word.
  graph.no_model, graph.refuses = nil, nil
  for round = 1, 200 do
    while deliver() do end
    step_graph()
    events.tool()
    events.provider(true)
    events.compacted()
    if #runs > 0 and round % 3 == 0 then events.workflow_ends() end
    if round == 80 or round == 140 then events.prompt() end
  end

  for _, prompt in ipairs(prompts) do
    assert(ends[prompt] == 1, ("seed %d: %s ended %d times"):format(seed, prompt, ends[prompt] or 0))
  end
  return log
end

for seed = 1, CASES do
  local saved
  if seed % 3 == 0 then
    -- A session that an engine left behind when it stopped at some point.
    saved = play(seed + 1000000)
    for _ = 1, seed % 2 == 0 and dice(seed)(#saved // 2) or 0 do table.remove(saved) end
  end
  play(seed, saved)
end
