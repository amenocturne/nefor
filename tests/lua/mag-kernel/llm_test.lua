local function assert_eq(actual, expected, msg)
  if actual ~= expected then
    error(string.format(
      "assertion failed: %s\n  expected: %s\n  actual:   %s",
      msg or "values differ", tostring(expected), tostring(actual)), 2)
  end
end

local function find_kind(msgs, kind)
  for _, m in ipairs(msgs) do
    if m.kind == kind then return m end
  end
  return nil
end

-- Each prompt brings the choice of a model, and the turn before it goes on with its own.
package.path = _repo_root .. "/examples/nefor-agent/?.lua;" .. package.path
local stock = require("nodes.model_turn")
local function each_turn_has_its_model(tokens)
  local json = nefor.json
  local cid = "generation:conversation"
  local reader = require("libs.conversation-manager").new()
  local commands, replies, requests, done = {}, {}, {}, {}
  local runtime = require("libs.conversation-manager.runtime").build({ store = reader,
    emit = function(payload) replies[#replies + 1] = json.decode(payload).body end,
    now = function() return "test" end })
  local recorded = {}
  local function changed_pair(pair)
    assert_eq(pair.provider, "q")
    assert_eq(pair.model, "new")
  end
  local receive = stock.new(function(body)
    commands[#commands + 1] = json.decode(json.encode(body))
  end, { read = true }, require("libs.model-context").new { result_bytes = 32 * 1024, round_bytes = 96 * 1024 })
  local params = { model_profile = "current", tools = { "read" }, tool_approval_policy = { constructor = "Default" } }
  local context_of_run = { scope = "fixture/run", conversation_id = cid, model_snapshot = { profiles = { current = {} },
    compaction_policy = { soft_percent = 60, step_percent = 10, hard_percent = 90 } } }
  local accepted, compact
  local function manager(body)
    runtime.receive_msg({ origin = "step", payload = json.encode({ type = "event", from = "mag-model-turn", ts = "test", body = body }) })
  end
  local function pump()
    while #commands > 0 or #replies > 0 do
      while #commands > 0 do
        local body = table.remove(commands, 1)
        if body.kind == "graph.node.done" then
          assert(not done[body.firing_id], "duplicate firing completion")
          assert(#body.outputs <= 1)
          done[body.firing_id] = body.outputs[1] or "nothing"
        elseif body.kind == "conversation.compaction.prepare.request" then
          replies[#replies + 1] = { kind = "conversation.compaction.prepared", request_id = body.request_id,
            provider = body.provider, outcome = { kind = "Ready", regular_window = 100, capability = { kind = "supported" } } }
        elseif body.kind == "conversation.provider.invoke.request" then
          assert_eq(body.context_watermark, reader:peek(cid).last_sequence)
          requests[#requests + 1] = body
        else
          if body.kind == "conversation.context.compact.request" then compact = body end
          manager(body)
        end
      end
      while #replies > 0 do
        local body = table.remove(replies, 1)
        assert(not body.kind:find("rejected", 1, true), json.encode(body))
        if body.kind == "conversation.fact.recorded" then recorded[#recorded + 1] = body.event end
        if body.kind == "conversation.context.compact.accepted" then accepted = body end
        receive(body)
      end
    end
  end
  local function input(id, kind, value)
    receive(json.decode(json.encode({ kind = "mag.model_turn", run_id = "run", node_id = "model", firing_id = id,
      params = params, context = context_of_run, input = { constructor = kind, value = value } })))
    pump()
  end
  local absent = { present = false, value = "" }
  local function prompt(id, occurrence, selection)
    input(id, "Begin", { turn_id = id, occurrence = occurrence, selection = selection, messages = { { content = id,
      submission_ids = json.mark_array({}), delivery_id = absent, input_cause = absent, authored_prompt = absent } } })
  end
  local function provider_requests(n)
    assert_eq(#requests, n)
    return requests[n]
  end
  local function reply(request, result)
    receive({ kind = "conversation.provider.event", event = "completed", provider = request.provider,
      request_id = request.request_id, conversation_id = cid, result = result })
    pump()
  end
  local function tool_round(request, firing, usage)
    local id = "call-" .. firing
    reply(request, { tool_calls = {{ id = id, name = "read", arguments = {} }},
      latest_response_usage = usage and { kind = "completed_response", total_tokens = usage } })
    assert_eq(done[firing].wire, "nefor.model.ToolCalls")
    assert_eq(done[firing].value.calls[1].id, id)
    receive({ kind = "gate.tool.invoke", id = id, name = "read", invocation = { capability_id = id,
      run_id = "run", actor_id = "tools", model_actor_id = "model", conversation_id = cid,
      tool_slot = { firing_id = id, index = 1 } } })
    receive({ kind = "tool.result", id = id, output = "ok" })
    input(id, "Results", { executor = "tools", firing_id = id, results = json.mark_array({{
      id = id, name = "read", origin = { constructor = "Conversation", value = cid },
      settlement = { constructor = "Returned", value = id } }}) })
  end
  manager({ kind = "conversation.fact.append", fact = { event_id = "created", conversation_id = cid, kind = "created",
    provenance = { provider = "p", model = "old" } } })
  prompt("A", 1, { provider = "p", model = "old", reasoning_effort = { present = true, value = "low" }, provider_options = {} })
  prompt("B", 2, { provider = "q", model = "new", reasoning_effort = absent, provider_options = { mode = "exact" } })
  local first = provider_requests(1)
  assert_eq(first.model, "old")
  assert_eq(first.reasoning_effort, "low")
  tool_round(first, "A")
  local continued = provider_requests(2)
  assert(continued.request_id ~= first.request_id)
  assert_eq(continued.provider, "p")
  assert_eq(continued.model, "old")
  local history = reader:context(cid).messages
  assert_eq(history[#history].tool_call_id, "call-A")
  assert(not done.B and not done["call-A"])
  receive({ kind = "graph.node.signal", run_id = "run", node_id = "model", name = "steer",
    message = { text = "only for A" } })
  pump()
  provider_requests(2)
  reply(continued, { text = "A done" })
  assert_eq(done["call-A"].wire, "nefor.model.Report")
  assert_eq(done["call-A"].value[2].value.value, "A done")
  local queued = provider_requests(3)
  changed_pair(queued)
  assert_eq(queued.reasoning_effort, nil)
  assert_eq(queued.provider_options.mode, "exact")
  history = reader:context(cid).messages
  assert_eq(history[#history].content, "B")
  tool_round(queued, "B", tokens)
  for _, message in ipairs(reader:context(cid).messages) do
    assert(message.content ~= "only for A", "terminal steer cannot restart A or leak into B")
  end
  local invocation, answer = 4, "B done"

  local function context(provider, name)
    return reader:context(cid, { provider = provider, model = name })
  end
  if tokens < 90 then
    local request = provider_requests(invocation)
    changed_pair(request)
    assert(request.notice_id, "the changed pair's continuation must carry its canonical notice")
    assert_eq(find_kind(recorded, "context_notice_appended").notice_id, request.notice_id)
    local view = context("q", "new")
    receive({ kind = "conversation.provider.context_included", request_id = request.request_id,
      conversation_id = cid, provider = "q", model = "new", notice_id = request.notice_id,
      epoch_id = request.epoch_id, context_watermark = view.watermark, history_id = view.history_id })
    reply(request, { text = answer })
    local after = context("q", "new")
    assert_eq(after.policy_state.delivered_notice_id, request.notice_id)
    local manual = { kind = "conversation.context.compact.request", conversation_id = cid, request_id = "manual", trigger = "manual", history_cutoff = 0,
      provider = "q", model = "new", history_id = after.history_id, context_watermark = after.watermark,
      epoch_id = after.policy_state.epoch_id }
    manager(manual)
    assert_eq(replies[#replies].kind, "conversation.context.compact.rejected")
    assert_eq(replies[#replies].code, "stale_compaction_binding")
    manual.provider, manual.model = "p", "old"
    manager(manual)
    assert_eq(replies[#replies].kind, "conversation.context.compact.accepted")
  else
    provider_requests(invocation - 1)
    assert(accepted, "the hard compaction request must be recorded before another model request")
    assert_eq(accepted.request_id, compact.request_id)
    local op = reader:peek(cid).compaction_by_id[accepted.request_id]
    assert_eq(op.provider, "q")
    assert_eq(op.model, "new")
    manager({ kind = "conversation.context.compact.complete", conversation_id = cid,
      request_id = op.request_id, epoch_id = compact.epoch_id, history_id = compact.history_id,
      provider = "q", model = "new", compatibility = { provider = "q", model = "new", format = "fixture" },
      checkpoint = { provider = "q", model = "new", format = "fixture", artifact = { data = "checkpoint" } } })
    pump()
    local request = provider_requests(invocation)
    changed_pair(request)
    assert(context("q", "new").compaction)
    assert_eq(context("p", "old").compaction, nil)
    reply(request, { text = answer })
  end
  local finished = done["call-B"]
  assert_eq(finished.wire, "nefor.model.Report")
  assert_eq(finished.value[2].value.value, answer)
  provider_requests(invocation)
end

each_turn_has_its_model(81)
each_turn_has_its_model(95)

-- A resumed process restarts run numbering, so the same scope and sequence meet
-- an already stored conversation; only the run id tells the two apart.
local function usage_of_resumed_request()
  local json = nefor.json
  local cid = "session/conversation"
  local store = require("libs.conversation-manager").new()
  local commands, replies, requests, recorded, done, prepared = {}, {}, {}, {}, {}, {}
  local runtime = require("libs.conversation-manager.runtime").build({ store = store,
    emit = function(payload) replies[#replies + 1] = json.decode(payload).body end,
    now = function() return "test" end })
  local function manager(body)
    runtime.receive_msg({ origin = "step", payload = json.encode({ type = "event", from = "mag-model-turn", ts = "test", body = body }) })
  end
  manager({ kind = "conversation.fact.append", fact = { event_id = "created", conversation_id = cid, kind = "created" } })
  local receive
  local function pump()
    while #commands > 0 or #replies > 0 do
      while #commands > 0 do
        local body = table.remove(commands, 1)
        if body.kind == "graph.node.done" then done[body.firing_id] = body.outputs[1]
        elseif body.kind == "conversation.compaction.prepare.request" then
          prepared[#prepared + 1] = body.request_id
          replies[#replies + 1] = { kind = "conversation.compaction.prepared", request_id = body.request_id,
            provider = body.provider, outcome = { kind = "Ready", regular_window = 100, capability = { kind = "supported" } } }
        else
          if body.kind == "conversation.provider.invoke.request" then requests[#requests + 1] = body end
          manager(body)
        end
      end
      while #replies > 0 do
        local body = table.remove(replies, 1)
        if body.kind == "conversation.fact.recorded" then recorded[#recorded + 1] = body.event end
        assert(not body.kind:find("rejected", 1, true), json.encode(body))
        receive(body)
      end
    end
  end
  local params = { model_profile = "current", tools = {}, tool_approval_policy = { constructor = "Default" } }
  local snapshot = { profiles = { current = {} }, compaction_policy = { kind = "Disabled" } }
  local function process(run_id, firing)
    receive = stock.new(function(body) commands[#commands + 1] = json.decode(json.encode(body)) end, {})
    receive(json.decode(json.encode({ kind = "mag.model_turn", run_id = run_id, node_id = "model", firing_id = firing,
      params = params, context = { scope = "r1", session_id = "session", conversation_id = cid, model_snapshot = snapshot },
      input = { constructor = "Begin", value = { turn_id = "turn-" .. firing, occurrence = 1,
        selection = { provider = "p", model = "m", reasoning_effort = { present = false, value = "" }, provider_options = {} },
        messages = {{ content = firing, submission_ids = json.mark_array({}), delivery_id = { present = false, value = "" },
          input_cause = { present = false, value = "" }, authored_prompt = { present = true, value = firing } }} } } })))
    pump()
    local request = requests[#requests]
    local answer = { kind = "conversation.provider.event", event = "completed", provider = "p",
      request_id = request.request_id, conversation_id = cid, result = { text = "answer" },
      latest_response_usage = { kind = "completed_response", total_tokens = 10 * #requests } }
    manager(answer)
    receive(answer)
    pump()
    assert_eq(done[firing].wire, "nefor.model.Report", json.encode(done[firing]))
    return request
  end
  local first, second = process("run-before-restart", "a"), process("run-after-restart", "b")
  assert(first.request_id ~= second.request_id, "a resumed process must not reuse an earlier provider request id")
  local usage = {}
  for _, event in ipairs(recorded) do
    if event.kind == "response_usage_recorded" then usage[event.request_id] = true end
  end
  assert(usage[first.request_id] and usage[second.request_id], "both processes' usage facts are recorded")
  assert(#prepared == 2 and prepared[1] ~= prepared[2], "compaction request ids also differ across processes")
end
usage_of_resumed_request()

print("mag-kernel llm_test: all assertions passed")
