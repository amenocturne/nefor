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

local function count_kind(messages, kind)
  local count = 0
  for _, message in ipairs(messages) do
    if message.kind == kind then count = count + 1 end
  end
  return count
end

-- Selection changes at the next provider round, not at conversation creation.
package.path = _repo_root .. "/examples/nefor-agent/?.lua;" .. package.path
local stock = require("nodes.model_turn")
local function generation_selection_with_compaction(tokens, same_turn)
  local json = nefor.json
  local cid = "generation:conversation"
  local service = require("libs.conversation-manager.service").new()
  local writer, reader = service:writer(), service:reader()
  local commands, replies, requests, done = {}, {}, {}, {}
  local runtime = require("libs.conversation-manager.runtime").build({ service = service,
    emit = function(payload) replies[#replies + 1] = json.decode(payload).body end,
    check_frame = function() return true end, now = function() return "test" end })
  local recorded = {}
  local function changed_pair(pair)
    assert_eq(pair.provider, "q")
    assert_eq(pair.model, "new")
  end
  local receive = stock.new(function(body)
    if same_turn and body.provider == "q" and (body.kind == "conversation.provider.invoke.request"
        or body.kind == "conversation.compaction.prepare.request") then
      assert_eq(count_kind(recorded, "generation_pair_selected"), 1, "preflight and invoke wait for pair receipt")
    end
    commands[#commands + 1] = json.decode(json.encode(body))
  end, { read = true })
  local params = { provider = "p", model = "old", conversation_id = cid, tools = { "read" },
    live_report = false, model_profile = { present = false, value = "" },
    reasoning_effort = { present = true, value = "low" }, tool_approval_policy = { constructor = "Default" },
    compaction_policy = { constructor = "Thresholds", value = { soft_percent = 60, step_percent = 10, hard_percent = 90 } } }
  local accepted, compact
  local function manager(body)
    runtime.receive_msg({ origin = "step", payload = json.encode({ type = "event", from = "mag-model-turn", ts = "test", body = body }) })
  end
  local function pump()
    while #commands > 0 or #replies > 0 do
      while #commands > 0 do
        local body = table.remove(commands, 1)
        if body.kind == "graph.node.done" then
          assert_eq(body.output.wire, "nefor.llm.TurnOutput")
          assert(not done[body.firing_id], "duplicate firing completion")
          done[body.firing_id] = body.output.value
        elseif body.kind == "conversation.compaction.prepare.request" then
          replies[#replies + 1] = { kind = "conversation.compaction.prepared", request_id = body.request_id,
            provider = body.provider, outcome = { kind = "Ready", regular_window = 100, capability = { kind = "supported" } } }
        elseif body.kind == "conversation.provider.invoke.request" then
          assert_eq(body.context_watermark, reader:watermark(cid))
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
      params = params, context = { scope = "fixture/run" }, input = { constructor = kind, value = value } })))
    pump()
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
  local function tool_round(request, prompt, usage)
    local id = "call-" .. prompt
    reply(request, { tool_calls = {{ id = id, name = "read", arguments = {} }},
      latest_response_usage = usage and { kind = "completed_response", total_tokens = usage } })
    assert_eq(done[prompt].constructor, "ToolCalls")
    assert_eq(done[prompt].value.calls[1].id, id)
    receive({ kind = "gate.tool.invoke", id = id, name = "read", invocation = { capability_id = id,
      run_id = "run", actor_id = "tools", model_actor_id = "model", conversation_id = cid,
      tool_slot = { firing_id = id, index = 1 } } })
    receive({ kind = "tool.result", id = id, output = "ok" })
    input(id, "Right", { feedback = { executor = "tools", firing_id = id, results = json.mark_array({{
      id = id, name = "read", origin = { constructor = "Conversation", value = cid },
      settlement = { constructor = "Returned", value = id } }}) },
      following = json.mark_array({}) })
  end
  input("A", "Left", "A")
  if not same_turn then input("B", "Left", "B") end
  local first = provider_requests(1)
  local selection = { provider = "q", model = "new", reasoning_effort = { present = false, value = "" },
    provider_options = { mode = "exact" } }
  input("options", "Options", selection)
  assert_eq(done.options.constructor, "OptionsApplied")
  assert_eq(done.options.value.model, "new")
  assert(not done.A and not done.B)
  provider_requests(1)
  input("invalid", "Options", { provider = "r", model = "", reasoning_effort = selection.reasoning_effort, provider_options = {} })
  assert_eq(done.invalid.constructor, "Finished")
  assert_eq(done.invalid.value.constructor, "Error")
  assert_eq(done.invalid.value.value.reason.constructor, "ProviderError")
  local diagnostic = assert(done.invalid.value.value.reason.value.message)
  provider_requests(1)
  done.options.value.provider_options.mode = "changed ack"
  selection.provider_options.mode = "changed input"
  assert_eq(first.provider, "p")
  assert_eq(first.model, "old")
  assert_eq(first.reasoning_effort, "low")
  assert_eq(count_kind(recorded, "generation_pair_selected"), 0, "Options leaves the active request unchanged")
  tool_round(first, "A")
  local continued = provider_requests(2)
  assert(continued.request_id ~= first.request_id)
  assert_eq(continued.provider, "q")
  assert_eq(continued.model, "new")
  assert_eq(continued.reasoning_effort, nil)
  assert_eq(continued.provider_options.mode, "exact")
  local history = reader:context(cid).messages
  assert_eq(history[#history].tool_call_id, "call-A")
  assert(not done.B and not done["call-A"])
  if same_turn then
    tool_round(continued, "call-A", tokens)
    assert(not done["call-call-A"])
  else
    receive({ kind = "graph.node.signal", run_id = "run", node_id = "model", name = "steer",
      message = { text = "only for A" } })
    pump()
    provider_requests(2)
    reply(continued, { text = "A done" })
    assert_eq(done["call-A"].constructor, "Finished")
    assert_eq(done["call-A"].value.value, "A done")
    local queued = provider_requests(3)
    assert_eq(queued.provider, "q")
    assert_eq(queued.model, "new")
    assert_eq(queued.reasoning_effort, nil)
    assert_eq(queued.provider_options.mode, "exact")
    history = reader:context(cid).messages
    assert_eq(history[#history].content, "B")
    tool_round(queued, "B", tokens)
    for _, message in ipairs(reader:context(cid).messages) do
      assert(message.content ~= "only for A", "terminal steer cannot restart A or leak into B")
    end
  end
  local invocation = same_turn and 3 or 4
  local answer = same_turn and "A done" or "B done"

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
    local op = writer:owned(cid).compaction_by_id[accepted.request_id]
    local reconstructed = assert(reader:accepted_compaction(cid, op.request_id, op.requested_sequence))
    assert_eq(reconstructed.request.provider, "q")
    assert_eq(reconstructed.request.model, "new")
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
  local finished = done[same_turn and "call-call-A" or "call-B"]
  assert_eq(finished.constructor, "Finished")
  assert_eq(finished.value.value, answer)
  provider_requests(invocation)
  if same_turn then
    assert_eq(count_kind(recorded, "generation_pair_selected"), 1)
    local selected = find_kind(recorded, "generation_pair_selected")
    changed_pair(selected)
    local function check_turn(snapshot)
      assert_eq(#snapshot.turns, 1)
      local opening = snapshot.turns[1].provenance
      for _, provenance in ipairs({ snapshot.provenance, opening }) do
        assert_eq(provenance.provider, "p")
        assert_eq(provenance.model, "old")
      end
      assert_eq(selected.actor_id, opening.actor_id)
      assert_eq(selected.run_id, opening.run_id)
      changed_pair(snapshot.turns[1].generation_pair)
    end
    check_turn(writer:owned(cid))
    local replay = require("libs.conversation-manager.service").new():writer()
    local binding = tokens < 90 and "context_notice_appended" or "context_compaction_requested"
    assert_eq(count_kind(recorded, binding), 1)
    for _, event in ipairs(recorded) do
      if event.kind == binding then
        changed_pair(event)
        assert_eq(event.turn_id, assert(selected.turn_id))
        -- At the identical history and watermark, only the selected pair is valid.
        local function reject_pair(provider, model_name)
          local wrong = json.decode(json.encode(event))
          wrong.sequence, wrong.provider, wrong.model = nil, provider, model_name
          local appended, failure = replay:append(wrong)
          assert_eq(appended, nil)
          assert_eq(failure.code, tokens < 90 and "stale_notice_binding" or "stale_compaction_binding")
          assert_eq(replay:owned(cid).last_sequence, event.sequence - 1)
        end
        reject_pair("p", "old")
        reject_pair("p", "new")
        reject_pair("q", "old")
      end
      local applied, failure = replay:apply_recorded(event)
      assert(applied, failure and failure.code)
    end
    check_turn(replay:owned(cid))
  end
  return diagnostic
end

local notice_error = generation_selection_with_compaction(81)
local compact_error = generation_selection_with_compaction(95)
local same_turn_notice = generation_selection_with_compaction(81, true)
local same_turn_checkpoint = generation_selection_with_compaction(95, true)
for _, diagnostic in ipairs({ notice_error, compact_error, same_turn_notice, same_turn_checkpoint }) do
  assert(diagnostic:find("model must be a non-empty string", 1, true), diagnostic)
end
-- A resumed process restarts run numbering, so the same scope and sequence meet
-- an already stored conversation; only the run id tells the two apart.
local function usage_of_resumed_request()
  local json = nefor.json
  local cid = "session/conversation"
  local service = require("libs.conversation-manager.service").new()
  local commands, replies, requests, recorded, done, prepared = {}, {}, {}, {}, {}, {}
  local runtime = require("libs.conversation-manager.runtime").build({ service = service,
    emit = function(payload) replies[#replies + 1] = json.decode(payload).body end,
    check_frame = function() return true end, now = function() return "test" end })
  local function manager(body)
    runtime.receive_msg({ origin = "step", payload = json.encode({ type = "event", from = "mag-model-turn", ts = "test", body = body }) })
  end
  manager({ kind = "conversation.fact.append", fact = { event_id = "created", conversation_id = cid, kind = "created" } })
  local receive
  local function pump()
    while #commands > 0 or #replies > 0 do
      while #commands > 0 do
        local body = table.remove(commands, 1)
        if body.kind == "graph.node.done" then done[body.firing_id] = body.output.value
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
  local params = { provider = "p", model = "m", conversation_id = cid, tools = {}, root_conversation = true,
    live_report = false, model_profile = { present = false, value = "" },
    reasoning_effort = { present = false, value = "" }, tool_approval_policy = { constructor = "Default" },
    compaction_policy = { constructor = "Disabled", value = json.decode("null") } }
  local function process(run_id, firing)
    receive = stock.new(function(body) commands[#commands + 1] = json.decode(json.encode(body)) end, {})
    receive(json.decode(json.encode({ kind = "mag.model_turn", run_id = run_id, node_id = "model", firing_id = firing,
      params = params, context = { scope = "r1", session_id = "session", conversation_id = cid },
      input = { constructor = "Begin", value = { turn_id = "turn-" .. firing, occurrence = 1,
        selection = { provider = "p", model = "m", reasoning_effort = { present = false, value = "" }, provider_options = {} },
        messages = {{ content = firing, submission_ids = json.mark_array({}), delivery_id = { present = false, value = "" },
          input_cause = { present = false, value = "" }, authored_prompt = { present = true, value = firing } }} } } })))
    pump()
    local request = requests[#requests]
    manager({ kind = "conversation.provider.event.reported", event = "completed", provider = "p", request_id = request.request_id,
      conversation_id = cid, result = { text = "answer" },
      latest_response_usage = { kind = "completed_response", total_tokens = 10 * #requests } })
    pump()
    assert_eq(done[firing].constructor, "Finished", json.encode(done[firing]))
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
