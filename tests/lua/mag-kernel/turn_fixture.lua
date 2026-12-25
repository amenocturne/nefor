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
  local registered = {}
  for _, name in ipairs(opts.tools) do registered[name] = true end
  local receive = require("nodes.model_turn").new(function(body)
    local kind = body.kind
    if kind == "graph.node.done" then
      assert(not t.done[body.firing_id] and (body.outputs or body.error), json.encode(body))
      local given = body.outputs and body.outputs[1]
      t.done[body.firing_id] = body.error or given or "nothing"
    elseif kind == "mag.schema" then
      assert(body.schema == opts.schema and not body.source)
      enqueue { kind = "mag.schema_result", id = body.id, json_schema = { type = "string" } }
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
      context = { scope = "fixture/run" }, input = { constructor = kind, value = value },
      params = { provider = opts.provider, model = "offline", conversation_id = "worker", system = opts.system or "",
        tools = opts.tools, live_report = opts.live or false, schema = opts.schema, model_profile = absent,
        reasoning_effort = absent, provider_options = {}, tool_approval_policy = { constructor = "Default" },
        compaction_policy = opts.policy or { constructor = "Disabled" } } }
  end
  function t.event(body)
    local request = assert(t.requests[#t.requests])
    body.kind, body.provider = "conversation.provider.event", request.provider
    body.conversation_id, body.request_id = request.conversation_id, request.request_id
    t.step(body)
  end
  function t.feedback(results, following)
    local handle = { executor = "worker.run-tool", firing_id = "firing:1", results = json.mark_array({}) }
    for i, result in ipairs(results) do
      local id = "cap:" .. i
      t.step { kind = "gate.tool.invoke", id = id, name = result.name, invocation = { capability_id = id,
        conversation_id = "worker", run_id = "run", actor_id = handle.executor, model_actor_id = "model",
        tool_slot = { firing_id = handle.firing_id, index = i } } }
      local reply = json.decode(json.encode(result))
      reply.kind, reply.id = "tool.result", id
      t.step(reply)
      handle.results[i] = { id = result.id, name = result.name, origin = { constructor = "Conversation", value = "worker" },
        settlement = { constructor = result.error and "Failed" or "Returned", value = id } }
    end
    t.fire("feedback", "Right", { feedback = handle, following = following or json.mark_array({}) })
    return handle
  end
  return t
end
