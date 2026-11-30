-- Compare the serialized private completion request, not the recorded facts:
-- the compositor or translator can drop content after it has been recorded.
local kernel = assert(package.searchpath("kinds", package.path)):match("^(.*)/")
local root = kernel .. "/../../../.."
package.path = root .. "/plugins/openai-provider/lua/?/init.lua;" .. package.path
local Async = dofile(root .. "/tests/lua/mag-kernel/async_compaction_fixture.lua")
local boundary = require("factories.provider-boundary")
local tool_result = require("factories.tool-result")
local compositor = require("libs.compositors.provider")
local translator = require("openai-provider").translator
local service_lib = require("libs.conversation-manager.service")
local runtime = require("libs.conversation-manager.runtime")
local conversation_protocol = require("nefor.conversation_protocol")
local provider_protocol = require("nefor.provider_protocol")
local json = nefor.json
local baseline = os.getenv("NEFOR_PARITY_BASELINE") == "1"

local function turn(message)
  return { shape = "single", messages = {
    { from = "upstream", tag = "generic-provider.ProviderOut", message = message },
  } }
end

local function continuation_request(results, label)
  local service = service_lib.new()
  local reader = service:reader()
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
    deliver = function(name, payload)
      requests[#requests + 1] = { name = name, body = json.decode(payload).body }
    end,
  }
  local manager = runtime.build {
    service = service, now = now, replay_active = function() return false end,
    emit = function(payload)
      local event = json.decode(payload)
      if event.body.kind == conversation_protocol.fact_recorded.kind then
        facts[#facts + 1] = event.body.event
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
    manager.receive_msg { origin = "mag", payload = json.encode({
      type = "event", from = "mag", ts = now(), body = body,
    }) }
  end

  local id = "parity.llm"
  local conversation_id = id .. ":conversation"
  local transport = Async.new({
    prepare = function() return { kind = "Ready", capability = { kind = "supported" } } end,
    barrier = function(args) return { watermark = assert(reader:watermark(args.conversation_id)) } end,
    read = function(args) return reader:read(args) end,
  })
  local invocations, calls_event, prepared = {}, nil, nil
  local instance = assert(boundary.construct(id, {
    provider = "parity", model = "offline", output_type = "text-answer-id",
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
    conversation = { id = conversation_id, turn_id = id .. ":turn",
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
  instance.deliver(turn({ messages = { { role = "user", content = "read" } } }))
  assert(#requests == 1, label .. ": no initial provider request: " .. table.concat(errors, "\n"))

  local calls = {}
  for i, result in ipairs(results) do
    calls[i] = { id = result.id, name = result.name, arguments = { path = result.id } }
  end
  instance.deliver({ kind = "reply", ref = invocations[1], result = { tool_calls = calls } })
  local adapter = tool_result.construct("parity.tool-result", {}, function(message)
    if message.kind == "generic-provider.ProviderOut" then
      prepared = message
      instance.deliver(turn(json.decode(json.encode(message))))
    end
  end)
  local external = {}
  for _, result in ipairs(results) do
    if not result.local_result then external[#external + 1] = result end
  end
  adapter.deliver({ firing_id = "firing:2", messages = { { message = { value = { results = external } } } } })

  assert(#requests == 2, label .. ": no unique continuation request: " .. table.concat(errors, "\n"))
  local request = requests[2]
  assert(request.name == "parity" and request.body.kind == "parity.completion.request",
    label .. ": expected native completion request")
  assert(invocations[2] ~= invocations[1] and request.body.request_id == invocations[2],
    label .. ": expected correlated continuation request")
  if not baseline and label == "batch" then
    dofile(root .. "/tests/lua/mag-kernel/inspector_parity_fixture.lua")(
      send, replies, id .. ":run", conversation_id, calls_event, external, prepared, request.body.messages)
  end
  return request.body.messages, facts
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
--   harness=engine/tests/starter_mag_kernel_test.rs
--   fixture=tests/lua/mag-kernel/tool_truncation_parity_test.lua
--   cp "$harness" "$baseline/$harness"
--   cp "$fixture" "$baseline/$fixture"
--   (cd "$baseline" && NEFOR_PARITY_BASELINE=1 CARGO_NET_OFFLINE=true CARGO_TARGET_DIR="$PWD/target" \
--     just test-engine starter_mag_kernel_test starter_mag_kernel_tool_truncation_parity -- --exact)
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
    local bounded, original_size = require("libs.model-context").prepare_text(large.output)
    assert(settlement.result == bounded and settlement.original_size == original_size
      and settlement.output_path == large.output_path, "settlement must retain the pre-allocation bytes and metadata")
  end
  assert(#messages == #case.results + 2, case.label .. ": continuation message count")
  for i, result in ipairs(case.results) do
    local message, golden = messages[i + 2], case.golden[i]
    local label = case.label .. " / " .. result.id
    assert(message.role == "tool" and message.tool_call_id == result.id, label .. ": tool message identity")
    local expected = golden
    if type(golden) == "table" then
      expected = result.output:sub(1, golden[1]) .. "\n\n" .. golden[3] .. "\n\n"
        .. result.output:sub(golden[2] + 1)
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
