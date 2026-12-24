-- Compare the serialized private completion request, not the recorded facts:
-- the compositor or translator can drop content after it has been recorded.
local kernel = assert(package.searchpath("kinds", package.path)):match("^(.*)/")
local root = kernel .. "/../../../.."
package.path = root .. "/plugins/openai/lua/?/init.lua;" .. package.path
local Async = dofile(root .. "/tests/lua/mag-kernel/async_compaction_fixture.lua")
local boundary = require("factories.provider-boundary")
local tool_result = require("factories.tool-result")
local compositor = require("libs.compositors.translated-provider")
local translator = require("libs.compositors.openai-translator").translator
local service_lib = require("libs.conversation-manager.service")
local runtime = require("libs.conversation-manager.runtime")
local conversation_protocol = require("nefor.conversation_protocol")
local provider_protocol = require("nefor.provider_protocol")
local model_context = require("libs.model-context")
local json = nefor.json
local baseline = os.getenv("NEFOR_PARITY_BASELINE") == "1"

local function turn(message)
  return { shape = "single", messages = {
    { from = "upstream", tag = "generic-provider.ProviderOut", message = message },
  } }
end

local function continuation_request(results, label, history, following)
  local service = service_lib.new()
  local reader = service:reader()
  local persisted = {}
  local provider = assert(compositor.spawn_spec("parity", { "unused" }, {
    selected_provider = function() return "parity" end,
    translator = translator,
    conversations = reader,
  }))
  local requests, errors, facts, replies = {}, {}, {}, {}
  local function now() return "test" end
  nefor.engine = {
    now = now,
    send = function(payload) errors[#errors + 1] = payload end,
    record_write = function(name, payload)
      requests[#requests + 1] = { name = name, body = json.decode(payload).body }
      return true
    end,
  }
  provider.send = function(value) return nefor.engine.record_write(provider.name, json.encode(value)) end
  local manager = runtime.build {
    inspector_transport = {
      take_request = function(_, env) return env.body.request end,
      publish_reply = function(reply) replies[#replies + 1] = reply end,
    },
    service = service, now = now,    emit = function(payload)
      local event = json.decode(payload)
      if event.body.kind == conversation_protocol.fact_recorded.kind then
        facts[#facts + 1] = event.body.event
        persisted[#persisted + 1] = payload
      elseif event.body.kind == conversation_protocol.tool_result_reply.kind then
        replies[#replies + 1] = event.body
      elseif event.body.kind == provider_protocol.generate.kind then
        provider.to_plugin({ event })
      elseif event.body.kind == conversation_protocol.fact_rejected.kind
          or event.body.kind == provider_protocol.invoke_rejected.kind then
        error(payload)
      end
    end,
  }
  local function send(body)
    if body.kind == conversation_protocol.tool_result_request.kind then
      body = conversation_protocol.inspector_request_pending { request = body }
    end
    manager.receive_msg { origin = "mag", payload = json.encode({
      type = "event", from = "mag", ts = now(), body = body,
    }) }
  end

  local id = "parity.llm"
  local conversation_id = id .. ":conversation"
  local transport = Async.new({
    prepare = function() return { kind = "Ready", capability = { kind = "supported" } } end,
    barrier = function(args) return { watermark = assert(reader:watermark(args.conversation_id)) } end,
    read = function(args) return reader:context(args.conversation_id, args) end,
  })
  local store = require("work-run").result_store()
  local invocations, calls_event, prepared, observation = {}, nil, nil, nil
  local instance = assert(boundary.construct(id, {
    provider = "parity", model = "offline", history = history, output_type = "text-answer-id",
    error_type = "agent-error-id", provider_error_type = "provider-error-id",
    tool_approval_policy = { constructor = "Default" }, compaction_policy = { constructor = "Disabled" },
  }, function(message)
    if message.kind == "generic-tool.ToolCalls" then calls_event = message end
    if message.kind ~= "capability.invoke" then return end
    invocations[#invocations + 1] = message.ref
    -- Stand in for the MAG process bridge; the context itself travels only
    -- as facts, and the real manager/compositor build the provider request.
    local request = provider_protocol.invoke_requested(message.request)
    request.provider, request.request_id = message.capability, message.ref
    send(request)
  end, {
    full_turn = following ~= nil,
    conversation = { take_results = store.take_results, id = conversation_id, turn_id = id .. ":turn",
      provenance = { actor_id = id, run_id = id .. ":run" },
      emit = function(fact) send(conversation_protocol.fact_append { fact = fact }) end },
    compaction = transport.facet,
    on_tool_calls = function(_, _, calls)
      for i, call in ipairs(calls) do
        local result = results[i]
        if result.local_result then
          call.runtime_result = result.output
          call.runtime_output_path = result.output_path
        end
      end
    end,
  }))
  transport.wrap(instance)
  if following then instance.deliver(turn({ value = { constructor = "Left", value = "read" } }))
  else instance.deliver(turn({ messages = { { role = "user", content = "read" } } })) end
  assert(#requests == 1, label .. ": no initial provider request: " .. table.concat(errors, "\n"))

  if history then return requests[1].body.messages end
  local calls = {}
  for i, result in ipairs(results) do
    calls[i] = { id = result.id, name = result.name, arguments = { path = result.id } }
  end
  instance.deliver({ kind = "reply", ref = invocations[1], result = { tool_calls = calls } })
  local adapter = require("tool-result").construct("parity.tool-result", {}, function(message, observed)
    if message.kind == "generic-provider.ProviderOut" then
      observation = observed
      prepared = json.decode(json.encode(message))
      instance.deliver(turn(prepared))
    end
  end, store)
  local external = {}
  for _, result in ipairs(results) do
    if not result.local_result then external[#external + 1] = result end
  end
  local handle = { executor = "worker.run-tool", firing_id = "firing:1", results = json.mark_array({}) }
  for i, result in ipairs(external) do
    handle.results[i] = { id = result.id, name = result.name, origin = { constructor = "Conversation", value = conversation_id },
      settlement = { constructor = result.error and "Failed" or "Returned", value = result.id } }
  end
  store.remember_results(handle, json.mark_array(external))
  if following then
    instance.deliver(turn({ value = { constructor = "Right", value = {
      feedback = handle, following = following,
    } } }))
  else
    adapter.deliver({ firing_id = "firing:2", messages = { { message = { value = handle } } } })
  end

  assert(#requests == 2, label .. ": no unique continuation request: " .. table.concat(errors, "\n"))
  local request = requests[2]
  assert(request.name == "parity" and request.body.kind == "parity.completion.request",
    label .. ": expected native completion request")
  assert(invocations[2] ~= invocations[1] and request.body.request_id == invocations[2],
    label .. ": expected correlated continuation request")
  if not baseline and (label == "batch" or label == "mixed-error") then
    dofile(root .. "/tests/lua/mag-kernel/inspector_parity_fixture.lua")(
      send, replies, id .. ":run", conversation_id, calls_event, external, handle, prepared, request.body.messages)
  end
  return request.body.messages, facts, prepared, persisted, conversation_id, observation, send, replies
end

local function result(id, lines)
  local rows = {}
  for i = 1, lines do
    rows[i] = string.format("%05d %s café € 🙂 %03d\n", i, id, i * 37 % 997)
  end
  return { id = id, name = "read", output = table.concat(rows),
    output_path = "/sessions/parity/mag/runs/run-1/read-" .. id .. ".output" }
end

-- Compact baseline: literal marker and the two zero-based byte offsets in
-- the original input. Rejoin the input slices and marker for whole-string equality.
-- To verify these bytes at the same sink using only tracked 5515ef56 modules,
-- run from the repo root (requires cached Cargo dependencies):
--   mkdir -p tmp
--   baseline=$(mktemp -d tmp/truncation-5515ef56.XXXXXX)
--   git archive 5515ef56 | tar -x -C "$baseline"
--   harness=executor/tests/example_mag_kernel_test.rs
--   fixture=tests/lua/mag-kernel/tool_truncation_parity_test.lua
--   cp "$harness" "$baseline/$harness"
--   cp "$fixture" "$baseline/$fixture"
--   (cd "$baseline" && NEFOR_PARITY_BASELINE=1 CARGO_NET_OFFLINE=true CARGO_TARGET_DIR="$PWD/target" \
--     just test engine example_mag_kernel_test example_mag_kernel_tool_truncation_parity -- --exact)
local large = result("a", 1600)
local local_large = result("bb", 1700)
-- The old tree predates request-local result merging. Give it the same
-- ordered values as external results to establish the provider byte oracle.
local_large.local_result = not baseline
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
  if not baseline and case.label == "single" then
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
      error(string.format("%s differs from 5515ef56 at byte offset %d (expected %d bytes, got %d)"
        .. "\n  expected bytes: %q\n  actual bytes:   %q\n  expected marker: %s\n  actual marker:   %s",
        label, pos - 1, #expected, #actual, expected:sub(pos, pos + 23), actual:sub(pos, pos + 23),
        expected:match("%[output truncated:.-%]") or "(none)",
        actual:match("%[output truncated:.-%]") or "(none)"))
    end
  end
end

if not baseline then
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
    for _, message in ipairs(prepared.value.content) do transport[message.tool_call_id] = message end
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
  assert(observation.value.content[1].status == "error" and observation.value.content[2].status == "ok",
    "an empty error and an empty success must have different observation statuses")
  assert(prepared.value.content[1].error == "" and prepared.value.content[1].content == nil)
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

if not baseline then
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
    entries[i] = require("libs.conversation-facts").tool_context_entry(assert(tool_result.prepare_raw(peer)))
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
