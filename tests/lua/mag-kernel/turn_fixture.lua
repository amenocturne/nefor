-- Drive one model with real conversation receipts. A test can hold a provider
-- request or compaction operation open and deliver another firing before replying.
local json = nefor.json
local absent = { present = false, value = "" }
return function(opts)
  local store = require("libs.conversation-manager").new()
  local t = { reader = store, facts = {}, requests = {}, done = {}, persisted = {}, operations = {} }
  local queue = {}
  local function enqueue(body) queue[#queue + 1] = body end
  local function now() return "test" end
  local manager = require("libs.conversation-manager.runtime").build {
    store = store, now = now,
    emit = function(payload)
      local body = json.decode(payload).body
      assert(not body.kind:find("rejected", 1, true), payload)
      if body.kind == "conversation.fact.recorded" then
        t.facts[#t.facts + 1] = body.event
        t.persisted[#t.persisted + 1] = payload
      elseif body.kind == "conversation.provider.invoke" then
        opts.provider_actor.handle(body)
      end
      enqueue(body)
    end,
  }
  function t.set_provider(actor) opts.provider_actor = actor end
  function t.send(body)
    manager.receive_msg { origin = "step", payload = json.encode {
      type = "event", from = "mag-model-turn", ts = now(), body = body,
    } }
  end
  -- The lead's host has begun the conversation.
  t.send { kind = "conversation.fact.append", fact = { event_id = "created", conversation_id = "lead", kind = "created" } }
  t.facts, t.persisted = {}, { t.persisted[1] }
  local registered = {}
  for _, name in ipairs(opts.tools) do registered[name] = true end
  local receive = require("nodes.model_turn").new(function(body)
    local kind = body.kind
    if kind == "graph.node.done" then
      assert(not t.done[body.firing_id] and (body.outputs or body.error), json.encode(body))
      local given = body.outputs and body.outputs[1]
      t.done[body.firing_id] = body.error or given or "nothing"
    elseif kind == "conversation.compaction.prepare.request" then
      enqueue { kind = "conversation.compaction.prepared", request_id = body.request_id, provider = body.provider,
        outcome = { kind = "Ready", regular_window = 100, capability = { kind = "supported" } } }
    elseif kind == "conversation.provider.invoke.request" then
      assert(body.context_watermark == t.reader:peek(body.conversation_id).last_sequence)
      t.requests[#t.requests + 1] = body
      if opts.provider_actor then t.send(body) end
    elseif kind == "conversation.context.compact.request" or kind == "conversation.context.compact.cancel" then
      t.operations[#t.operations + 1] = body
    else t.send(body) end
  end, registered, require("libs.model-context").new { result_bytes = 32 * 1024, round_bytes = 96 * 1024 })
  function t.step(body)
    enqueue(body)
    while #queue > 0 do receive(table.remove(queue, 1)) end
  end
  function t.fire(id, kind, value)
    t.step { kind = "mag.model_turn", node_id = "model", firing_id = id, run_id = "run",
      context = { scope = "fixture/run", conversation_id = "lead", model_snapshot = {
        profiles = { current = {} }, compaction_policy = opts.policy or { kind = "Disabled" } } },
      input = { constructor = kind, value = value },
      params = { model_profile = "current", tools = opts.tools, tool_approval_policy = { constructor = "Default" } } }
  end
  local occurrence = 0
  -- The person says something, and the turn that it starts has the id of the firing.
  function t.prompt(id, text, model)
    occurrence = occurrence + 1
    t.fire(id, "Begin", { turn_id = id, occurrence = occurrence,
      selection = { provider = opts.provider, model = model or "offline", reasoning_effort = absent, provider_options = {} },
      messages = { { content = text, submission_ids = json.mark_array({}), delivery_id = absent, input_cause = absent,
        authored_prompt = { present = true, value = text } } } })
  end
  -- How the turn has ended that this firing belongs to.
  function t.ended(id)
    local done = t.done[id]
    assert(done.wire == "nefor.model.Report", json.encode(done))
    return done.value[2]
  end
  function t.event(body)
    local request = assert(t.requests[#t.requests])
    body.kind, body.provider = "conversation.provider.event", request.provider
    body.conversation_id, body.request_id = request.conversation_id, request.request_id
    t.step(body)
  end
  function t.results(results)
    local handle = { executor = "lead-tools", firing_id = "firing:1", results = json.mark_array({}) }
    for i, result in ipairs(results) do
      local id = "cap:" .. i
      t.step { kind = "gate.tool.invoke", id = id, name = result.name, invocation = { capability_id = id,
        conversation_id = "lead", run_id = "run", actor_id = handle.executor, model_actor_id = "model",
        tool_slot = { firing_id = handle.firing_id, index = i } } }
      local reply = json.decode(json.encode(result))
      reply.kind, reply.id = "tool.result", id
      t.step(reply)
      handle.results[i] = { id = result.id, name = result.name, origin = { constructor = "Conversation", value = "lead" },
        settlement = { constructor = result.error and "Failed" or "Returned", value = id } }
    end
    t.fire("results", "Results", handle)
    return handle
  end
  return t
end
