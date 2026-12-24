-- Compare what the provider's client is asked, not the recorded facts: the
-- provider's actor can drop content after it has been recorded.
local root = _repo_root
local turn = dofile(root .. "/tests/lua/mag-kernel/turn_fixture.lua")
local messages_api = require("nodes.turn.messages")
local service_lib = require("libs.conversation-manager.service")
local conversation_protocol = require("nefor.conversation_protocol")
local model_context = require("libs.model-context")
local json = nefor.json
nefor.log = { warn = function() end }

local function continuation_request(results, label, history, following)
  local requests, errors, replies = {}, {}, {}
  local t = turn { history = history, provider = "parity", tools = { "read" }, inspector_transport = {
    take_request = function(_, env) return env.body.request end,
    publish_reply = function(reply) replies[#replies + 1] = reply end,
  } }
  t.set_provider(require("libs.compositors.provider").agent_side("parity", {
    stream = function(_, request)
      requests[#requests + 1] = request
      return { cancel = function() end }
    end,
  }, { conversations = t.reader }))
  local function now() return "test" end
  nefor.engine = {
    now = now,
    send = function(payload) errors[#errors + 1] = payload end,
  }
  if history then
    t.fire("first", "Left", "read")
    return requests[1].messages
  end
  t.fire("first", "Left", "read")
  assert(#requests == 1, table.concat(errors))
  local calls = {}
  for i, result in ipairs(results) do
    calls[i] = { id = result.id, name = result.name, arguments = { path = result.id } }
  end
  t.event { event = "completed", result = { tool_calls = calls } }
  local batch = t.done.first.value
  local handle = t.feedback(results, following)
  local prepared = assert(messages_api.of_results(batch.calls, results, {}))
  local function send(body) t.send(conversation_protocol.inspector_request_pending { request = body }) end
  local invocations = { t.requests[1].request_id, t.requests[2].request_id }
  assert(#requests == 2, label .. ": no unique continuation request: " .. table.concat(errors, "\n"))
  local request = requests[2]
  assert(invocations[2] ~= invocations[1], label .. ": expected a continuation request of its own")
  if (label == "batch" or label == "mixed-error") then
    dofile(root .. "/tests/lua/mag-kernel/inspector_parity_fixture.lua")(
      send, replies, "run", "worker", batch, results, handle, prepared, request.messages)
  end
  return request.messages, t.facts, prepared, t.persisted, "worker", handle, send, replies
end

local function result(id, lines)
  local rows = {}
  for i = 1, lines do
    rows[i] = string.format("%05d %s café € 🙂 %03d\n", i, id, i * 37 % 997)
  end
  return { id = id, name = "read", output = table.concat(rows),
    output_path = "/sessions/parity/mag/runs/run-1/read-" .. id .. ".output" }
end

local large = result("a", 1600)
local local_large = result("bb", 1700)
local cases = {
  { label = "single", results = { large }, golden = {
    { 24448, 35050, "[output truncated: original 43200 bytes; omitted 10602 bytes at zero-based half-open range [24448, 35050). Full output: /sessions/parity/mag/runs/run-1/read-a.output]" },
  } },
  -- Four large results exceed the shared budget even after per-item caps;
  -- the short sibling leaves a remainder when the rest is shared four ways.
  { label = "batch", results = { large, local_large,
    { id = "small", name = "read", output = "small sibling" },
    result("ccc", 1050), result("dddd", 1900) }, golden = {
    { 18302, 37099, "[output truncated: original 43200 bytes; omitted 18797 bytes at zero-based half-open range [18302, 37099). Full output: /sessions/parity/mag/runs/run-1/read-a.output]" },
    { 18299, 41499, "[output truncated: original 47600 bytes; omitted 23200 bytes at zero-based half-open range [18299, 41499). Full output: /sessions/parity/mag/runs/run-1/read-bb.output]" },
    "small sibling",
    { 18301, 24350, "[output truncated: original 30450 bytes; omitted 6049 bytes at zero-based half-open range [18301, 24350). Full output: /sessions/parity/mag/runs/run-1/read-ccc.output]" },
    { 18299, 50900, "[output truncated: original 57000 bytes; omitted 32601 bytes at zero-based half-open range [18299, 50900). Full output: /sessions/parity/mag/runs/run-1/read-dddd.output]" },
  } },
}

for _, case in ipairs(cases) do
  local messages, facts = continuation_request(case.results, case.label)
  if case.label == "single" then
    local exchange, message, settlement, settlements
    settlements = 0
    for _, fact in ipairs(facts) do
      if fact.kind == "tool_exchange_started" then exchange = fact end
      if fact.kind == "message_started" and fact.role == "tool" then message = fact end
      if fact.kind == "tool_result_recorded" then settlement, settlements = fact, settlements + 1 end
    end
    assert(settlements == 1 and settlement.exchange_id == exchange.exchange_id)
    assert(message.tool_call_id == exchange.tool_call_id and message.content == nil)
    for _, fact in ipairs(facts) do
      assert(fact.kind ~= "content_chunk_appended" or fact.message_id ~= message.message_id,
        "ordered tool message must not carry a second body chunk")
    end
    local bounded, original_size = model_context.prepare_text(large.output)
    assert(settlement.result == bounded and settlement.original_size == original_size
      and settlement.output_path == large.output_path, "settlement must retain the pre-allocation bytes and metadata")
  end
  assert(#messages == #case.results + 2, case.label .. ": continuation message count")
  for i, case_result in ipairs(case.results) do
    local message, golden = messages[i + 2], case.golden[i]
    local label = case.label .. " / " .. case_result.id
    assert(message.role == "tool" and message.tool_call_id == case_result.id, label .. ": tool message identity")
    local expected = golden
    if type(golden) == "table" then
      expected = case_result.output:sub(1, golden[1]) .. "\n\n" .. golden[3] .. "\n\n"
        .. case_result.output:sub(golden[2] + 1)
    end
    local actual = message.content
    assert(type(actual) == "string", label .. ": outbound tool content is " .. type(actual))
    if actual ~= expected then
      local pos = 1
      while pos <= #expected and expected:byte(pos) == actual:byte(pos) do pos = pos + 1 end
      error(string.format("%s differs from the expected text at byte offset %d (expected %d bytes, got %d)"
        .. "\n  expected bytes: %q\n  actual bytes:   %q\n  expected marker: %s\n  actual marker:   %s",
        label, pos - 1, #expected, #actual, expected:sub(pos, pos + 23), actual:sub(pos, pos + 23),
        expected:match("%[output truncated:.-%]") or "(none)",
        actual:match("%[output truncated:.-%]") or "(none)"))
    end
  end
end

do
  local oversized = result("error", 2200)
  oversized.error = oversized.output
  oversized.output = "not the model-facing error"
  local no_path = { id = oversized.id, name = oversized.name, error = oversized.error }
  local short = { id = "denied", name = "read", error = "tool denied by user" }
  local shared = result("ccc", 1050)
  shared.error, shared.output, shared.completion_delivery = shared.output, nil, "async"
  local error_cases = {
    { label = "single-error", results = { no_path } },
    { label = "mixed-error", results = { large, local_large, short, shared, oversized } },
  }
  for _, case in ipairs(error_cases) do
    -- At f00b236d the provider projection used raw prefixed errors and
    -- pre-item-capped successes as inputs to the shared allocator.
    local entries = {}
    for i, r in ipairs(case.results) do
      local value, size
      if r.error then value = "[tool error] " .. r.error
      else value, size = model_context.prepare_text(r.output) end
      entries[i] = { value = value, original_size = size, output_path = r.output_path }
    end
    local expected = model_context.project_tool_contents(entries)
    local messages, _, prepared, persisted, conversation_id = continuation_request(case.results, case.label)
    local restored = service_lib.new()
    local error_facts = {}
    for _, line in ipairs(persisted) do
      local fact = json.decode(line).body.event
      assert(restored:writer():apply_recorded(fact))
      if fact.kind == "tool_error_recorded" then error_facts[#error_facts + 1] = fact end
    end
    local replay = assert(restored:reader():context(conversation_id, { provider = "parity", model = "offline" }))
    local provider_rows, replay_rows = {}, {}
    for _, message in ipairs(messages) do
      if message.role == "tool" then provider_rows[message.tool_call_id] = message.content end
    end
    for _, message in ipairs(replay.messages) do
      if message.role == "tool" then replay_rows[message.tool_call_id] = message.content end
    end
    local transport, total = {}, 0
    for _, message in ipairs(prepared) do transport[message.tool_call_id] = message end
    for i, r in ipairs(case.results) do
      assert(provider_rows[r.id] == expected[i], "provider bytes changed for " .. r.id)
      assert(replay_rows[r.id] == expected[i], "replay bytes changed for " .. r.id)
      assert(restored:reader():tool_result_text(conversation_id, r.id) == expected[i])
      total = total + #expected[i]
      if r.error then
        assert(transport[r.id].error == r.error and transport[r.id].content == nil,
          "actor message must still carry the unchanged error")
        local fact = assert(table.remove(error_facts, 1))
        local retained, size = model_context.prepare_text(entries[i].value)
        assert(fact.error_format == "prefixed" and fact.error_content == nil and fact.result == nil)
        assert(fact.completion_delivery == r.completion_delivery)
        assert(fact.original_size == size and fact.output_path == r.output_path
          and "[tool error] " .. fact.error == retained and #retained <= model_context.ITEM_LIMIT,
          "serialized error fact must contain only the item-bounded body and its allocation metadata")
      end
    end
    assert(#error_facts == 0 and total <= model_context.TURN_LIMIT)
    assert(expected[#expected]:find("[output truncated:", 1, true))
  end

  local messages, facts, prepared, _, _, observation = continuation_request({
    { id = "empty-error", name = "read", error = "" },
    { id = "empty-output", name = "read", output = "" },
  }, "empty-settlements")
  assert(observation.results[1].settlement.constructor == "Failed" and observation.results[2].settlement.constructor == "Returned",
    "an empty error and an empty success must have different observation statuses")
  assert(prepared[1].error == "" and prepared[1].content == nil)
  assert(messages[3].content == "[tool error] " and messages[4].content == "",
    "only the empty error must carry the provider-facing error prefix")
  local settlements = {}
  for _, fact in ipairs(facts) do
    if fact.kind == "tool_error_recorded" or fact.kind == "tool_result_recorded" then
      settlements[#settlements + 1] = fact
    end
  end
  assert(#settlements == 2)
  assert(settlements[1].kind == "tool_error_recorded" and settlements[1].error == ""
    and settlements[1].error_format == "prefixed" and settlements[1].error_content == nil)
  assert(settlements[2].kind == "tool_result_recorded" and settlements[2].result == "")

  -- Authored history is not a continuation batch. This counterexample stays
  -- verbatim until the owner decides whether to change that contract.
  local raw_error = string.rep("x", model_context.ITEM_LIMIT)
  local body = "[tool error] " .. raw_error
  local authored = continuation_request({}, "authored-error", {
    { role = "assistant", tool_calls = { { id = "past", name = "read", arguments = {} } } },
    { role = "tool", tool_call_id = "past", name = "read", error = raw_error, content = body },
  })
  assert(authored[2].role == "tool" and authored[2].content == body and #body == 32781)
end

do
  dofile(root .. "/tests/lua/mag-kernel/tool_artifact_parity_fixture.lua")(continuation_request, cases[2].results)
  -- A real typed Right round reaches the same provider compositor with both
  -- tool settlements and ordered workflow/person nudges. Cold canonical fold
  -- must reconstruct those bytes without a stored second preview.
  local peers = { large, result("mixed-peer", 1900), result("mixed-error", 2200) }
  peers[3].error, peers[3].output = peers[3].output, nil
  local workflow_a = result("workflow-a", 1800).output
  local workflow_b = result("workflow-b", 1700).output
  local function workflow(text, path)
    return { constructor = "InternalAsyncCompletion", value = {
      before = "[[", text = text, after = "]]", output_path = { present = true, value = path },
    } }
  end
  local following = nefor.json.mark_array({
    workflow(workflow_a, "fixture/workflow-a"),
    { constructor = "Person", value = { text = "person outside the budget" } },
    workflow(workflow_b, "fixture/workflow-b"),
  })
  local entries = {}
  for i, peer in ipairs(peers) do
    entries[i] = require("libs.conversation-facts").tool_context_entry(assert(messages_api.of_results({ peer }, { peer }, {})[1]))
  end
  entries[4] = { value = workflow_a, output_path = "fixture/workflow-a" }
  entries[5] = { value = workflow_b, output_path = "fixture/workflow-b" }
  local expected, budgets = model_context.project_tool_contents_with_budgets(entries)
  local outbound, facts, _, retained, id = continuation_request(peers, "typed mixed round", nil, following)
  assert(budgets[1] < model_context.ITEM_LIMIT and #outbound == 8)
  local cold = service_lib.new()
  local k = 0
  for _, line in ipairs(retained) do assert(cold:writer():apply_recorded(json.decode(line).body.event)) end
  for _, fact in ipairs(facts) do
    if fact.kind == "tool_result_recorded" or fact.kind == "tool_error_recorded" then
      k = k + 1
      assert(fact.context_budget == budgets[k])
    end
  end
  assert(k == #peers)
  local restored = assert(cold:reader():context(id, { provider = "parity", model = "offline" }))
  assert(#restored.messages == #outbound)
  for i, peer in ipairs(peers) do
    assert(outbound[i + 2].tool_call_id == peer.id and outbound[i + 2].content == expected[i])
    assert(restored.messages[i + 2].tool_call_id == peer.id and restored.messages[i + 2].content == expected[i])
  end
  assert(outbound[6].content == "[[" .. expected[4] .. "]]" and outbound[7].content == "person outside the budget"
    and outbound[8].content == "[[" .. expected[5] .. "]]")
  for i = 6, 8 do assert(outbound[i].content == restored.messages[i].content) end
end
