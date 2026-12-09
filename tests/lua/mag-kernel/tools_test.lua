-- tests/lua/mag-kernel/tools_test.lua — factory-level unit tests for the
-- tool-boundary primitives: run-tool, tool-result.
--
-- Driven from `executor/tests/example_mag_kernel_test.rs` (same harness as
-- flow_test.lua): a bare Lua VM with a stub `nefor.log` and package.path
-- pointed at `plugins/mag/lua/mag-kernel/`.
--
-- Most cases exercise the factories directly — construct an instance, feed it
-- activation messages (graph deliveries and correlated replies), assert what
-- it emits. Emit is stubbed; there is no real tool-gate: capability.invoke
-- envelopes are captured and their refs replayed as reply activations, exactly
-- as routing.lua's bus_response would.

local Registry    = require("registry")
local run_tool    = require("factories.run-tool")
local tool_result = require("factories.tool-result")
local adapter     = require("factories.adapter")
local llm         = require("factories.llm")
local Async = dofile(package.searchpath("kinds", package.path):match("^(.*)/") .. "/../../../../tests/lua/mag-kernel/async_compaction_fixture.lua")
local model_context = require("libs.model-context")
local policy = require("libs.model-context-policy")

-- ------------------------------------------------------------------
-- helpers
-- ------------------------------------------------------------------

local function test_batch(batch)
  batch.request_local_tools = batch.request_local_tools or {}
  return { value = batch }
end

local function assert_eq(actual, expected, msg)
  if actual ~= expected then
    error(string.format(
      "assertion failed: %s\n  expected: %s\n  actual:   %s",
      msg or "values differ", tostring(expected), tostring(actual)), 2)
  end
end

local function assert_true(cond, msg)
  if not cond then error("assertion failed: " .. (msg or "(no message)"), 2) end
end

assert_eq(model_context.ITEM_LIMIT, policy.item_limit,
  "canonical Lua policy drives the per-result projection limit")
assert_eq(model_context.TURN_LIMIT, policy.continuation_limit,
  "canonical Lua policy drives the aggregate continuation limit")

local function capture()
  local out = {}
  return out, function(message) out[#out + 1] = message end
end

local function find_kind(msgs, kind)
  for _, m in ipairs(msgs) do
    if m.kind == kind then return m end
  end
  return nil
end

local function count_kind(msgs, kind)
  local n = 0
  for _, m in ipairs(msgs) do
    if m.kind == kind then n = n + 1 end
  end
  return n
end

local function collect_kind(msgs, kind)
  local out = {}
  for _, m in ipairs(msgs) do
    if m.kind == kind then out[#out + 1] = m end
  end
  return out
end

-- Single-input graph activation (routing.lua, the kernel⇄factory contract).
local function single(from, tag, message)
  return { shape = "single", messages = { { from = from, tag = tag, message = message } } }
end

-- A correlated reply activation, the way routing.lua's bus_response builds it
-- from a captured capability.invoke's ref.
local function reply(ref, result, err, completion_delivery)
  return {
    kind = "reply", ref = ref, result = result, error = err,
    completion_delivery = completion_delivery,
  }
end

-- ==================================================================
-- both factories declare well-formed contracts and register
-- ==================================================================

do
  local reg = Registry.new()
  for _, mod in ipairs({ run_tool, tool_result }) do
    local decl, err = reg:register({ declaration = mod.declaration, construct = mod.construct })
    assert_true(decl ~= nil and err == nil,
      "factory " .. tostring(mod.declaration.name) .. " registers cleanly: " .. tostring(err))
  end

  -- run-tool: ToolCalls in, the aggregated ToolHandle out (fixture-reconciled).
  local rt = reg:declaration("run-tool")
  assert_eq(rt.inputs.calls, "generic-tool.ToolCalls", "run-tool input is ToolCalls")
  assert_eq(rt.outputs[1], "generic-tool.ToolHandle", "run-tool output is ToolHandle")
  assert_eq(rt.signals[1], "kill", "run-tool declares the kill signal")

  -- tool-result: ToolHandle in, ProviderInput out.
  local tr = reg:declaration("tool-result")
  assert_eq(tr.inputs.handle, "generic-tool.ToolHandle", "tool-result input is ToolHandle")
  assert_eq(tr.outputs[1], "generic-provider.ProviderOut", "tool-result output is ProviderInput")
  assert_eq(#tr.signals, 0, "tool-result declares no signals (synchronous)")
end

-- Route two batches through the kernel before answering either. The second
-- batch must start while the first is still pending, and its reply must settle
-- only the second batch. This goes through the actual input firing machine and
-- reply correlation, not just the factory's deliver method.
do
  local routing = require("routing")
  local id = "overlapping-batches"
  local calls_wire, handle_wire = "generic-tool.ToolCalls", "generic-tool.ToolHandle"
  local calls_type = { kind = "named", name = "nefor.wire.ToolCalls", arguments = nefor.json.mark_array({}) }
  local handle_descriptor = { kind = "named", name = "nefor.wire.ToolHandle", arguments = nefor.json.mark_array({}) }
  local function typed_port(wire, descriptor)
    return { endpoint = { constructor = "ActorEndpoint", value = { id = id } }, wire = wire,
      type = descriptor, type_id = nefor.semantic_type.id(descriptor) }
  end
  local actor = { id = id, state = "alive", factory = "run-tool",
    params = { tool_approval_policy = { constructor = "ReadOnly" } },
    input = typed_port(calls_wire, calls_type), outputs = { typed_port(handle_wire, handle_descriptor) } }
  local registry = Registry.new()
  assert(registry:register(run_tool))
  local bus, emit_bus = capture()
  local handles, emit_handle = capture()
  local events, emit_event = capture()
  local sequence = 0
  local handle_type = { kind = "named", name = "nefor.wire.ToolHandle", arguments = {} }
  local router = routing.new({
    inventory = { get = function(target) if target == id then return actor end end },
    registry = registry,
    events = emit_event,
    output_port = function(_, wire)
      if wire == handle_wire then return { type = handle_type, type_id = nefor.semantic_type.id(handle_type) } end
    end,
    observe_output = function(_, wire, message)
      if wire == handle_wire then emit_handle(message) end
    end,
  })
  local work = require("work").new({
    construct = function(_, emit)
      return run_tool.construct(id, { tools = nefor.json.mark_array({}), tool_approval_policy = { constructor = "ReadOnly" } }, emit)
    end,
    done = function(done_id, done) router:on_done(done_id, done) end,
    bus = emit_bus,
    observe = emit_event,
    live = function(target) return target == id end,
    invocation_provenance = function(actor_id, capability)
      return { actor_id = actor_id, capability_id = capability }
    end,
    gen_id = function() sequence = sequence + 1; return "overlap-" .. sequence end,
  })
  router:set_host_for(function() return work end)
  for _, label in ipairs({ "first", "second" }) do
    router:deliver(id, require("typed-value").initial({ arrival_id = "arrival:" .. label, from = "model",
      type_id = actor.input.type_id, type = actor.input.type, constructor_id = actor.input.type_id,
      protocol_wire = calls_wire, payload = test_batch({
        calls = { { id = "same-id", name = "fs/read", args = { path = label .. ".txt" } } },
      }) }))
  end
  local requests = collect_kind(bus, "tool.invoke")
  assert_eq(#requests, 2, "both batches invoke before either receives a reply")
  assert_eq(#handles, 0, "neither batch has completed")
  local firings = collect_kind(events, "mag.firing")
  assert_eq(#firings, 2)
  assert_true(firings[1].firing_id ~= firings[2].firing_id)
  for i, request in ipairs(requests) do
    assert_eq(request.invocation.creator_policy, "ReadOnly", "policy comes from the installed actor")
    assert_eq(request.invocation.tool_slot.firing_id, firings[i].firing_id)
    assert_eq(request.invocation.tool_slot.index, 1)
  end
  for _, arrival in ipairs(collect_kind(events, "mag.arrival")) do
    assert_eq(arrival.control_metadata, nil, "no conversation lookup for standalone calls")
  end
  for index, label in ipairs({ "second", "first" }) do
    assert_true(work:bus_response({ id = requests[3 - index].id, result = { output = label } }))
    assert_eq(#handles, index, "each reply completes only its own batch")
    assert_eq(#handles[index].results, 1, "one result in each batch")
    assert_eq(handles[index].results[1].id, "same-id")
    assert_eq(handles[index].results[1].output.output, label)
    local arrivals = collect_kind(events, "mag.arrival")
    local output = arrivals[#arrivals]
    assert_eq(output.wire, handle_wire)
    assert_eq(output.control_metadata.firing_id, firings[3 - index].firing_id,
      "out-of-order replies stay with their own firing")
  end
end

-- ==================================================================
-- run-tool: ready on construct, id-signed
-- ==================================================================

do
  local msgs, emit = capture()
  local inst = run_tool.construct("docs-explorer.run-tool", {tools = nefor.json.mark_array({}), tool_approval_policy = { constructor = "Default" }}, emit)
  assert_true(inst ~= nil, "run-tool constructs")
  local ready = find_kind(msgs, "mag.ready")
  assert_true(ready ~= nil, "run-tool emits ready")
  assert_eq(ready.from, "docs-explorer.run-tool", "ready is id-signed")
end

-- ==================================================================
-- run-tool: the request-local tools the ToolCalls message names travel with
-- every invoke, so the tool surface can list them as callable by this agent
-- ==================================================================

do
  local msgs, emit = capture()
  local request_local = { "write_output", "submit_output" }
  local inst = run_tool.construct("typed", {
    tool_approval_policy = { constructor = "Default" }, tools = { "grep" },
  }, emit)
  inst.deliver(single("llm", "generic-tool.ToolCalls", test_batch({
    calls = {
      { id = "call-1", name = "bash", args = {} },
    },
    request_local_tools = request_local,
  })))
  local invokes = collect_kind(msgs, "capability.invoke")
  assert_eq(#invokes, 1, "only the pending call is invoked")
  assert_eq(invokes[1].capability, "bash", "an unlisted name still goes to the tool surface")
  assert_eq(invokes[1].request.request_local_tools, request_local,
    "invoke carries the request-local tools named beside the calls")
end

-- ==================================================================
-- run-tool: two calls → two capability.invokes each carrying the agent's
-- approval policy (and allowlist) from params; pending; replies aggregate into one ToolHandle
-- + mag.complete
-- ==================================================================

do
  local msgs, emit = capture()
  local params = { tool_approval_policy = { constructor = "ReadOnly" }, tools = { "fs/read", "grep" } }
  local tools = params.tools
  local inst = assert(run_tool.construct("rt", params, emit))
  assert_eq(params.tools, tools, "construction does not replace the caller's tool scope")
  assert_true(not nefor.json.is_array(tools), "construction does not mark the caller's tool scope")

  local pending = inst.deliver(single("llm", "generic-tool.ToolCalls", test_batch({
    calls = {
      { id = "call-1", name = "grep", args = { pattern = "foo" } },
      { id = "call-2", name = "fs/read", args = { path = "a.txt" } },
    },
  })))
  assert_eq(pending.status, "pending", "run-tool defers completion while calls are in flight")

  local invokes = collect_kind(msgs, "capability.invoke")
  assert_eq(#invokes, 2, "two calls fan out to two parallel capability.invokes")

  -- each invoke is id-signed, names its tool, and carries the per-node policy
  for _, inv in ipairs(invokes) do
    assert_eq(inv.from, "rt", "invoke is id-signed")
    assert_true(inv.request ~= nil, "invoke carries a request payload")
    assert_eq(inv.request.approval_policy, "ReadOnly", "invoke carries the agent's approval policy by name")
    assert_true(inv.request["da-policy"] == nil, "the wire names no approval mechanism")
    assert_true(inv.request.allowlist ~= tools, "invoke carries a copy of the tool scope")
    assert_true(nefor.json.is_array(inv.request.allowlist), "invoke carries a marked allowlist")
    assert_eq(nefor.json.encode(inv.request.allowlist), '["fs/read","grep"]',
      "invoke preserves the tool scope's names and order")
    assert_true(inv.request.request_local_tools == nil, "no request-local tools unless the calls name them")
  end
  assert_eq(invokes[1].capability, "grep", "first invoke targets the first tool")
  assert_eq(invokes[1].request.args.pattern, "foo", "first invoke carries the tool args")
  assert_eq(invokes[2].capability, "fs/read", "second invoke targets the second tool")

  -- no output yet — the batch is incomplete
  assert_true(find_kind(msgs, "generic-tool.ToolHandle") == nil, "no handle before both replies")

  -- reply to the SECOND call first: batch still incomplete, no output, no complete
  local before = #msgs
  local r2 = inst.deliver(reply(invokes[2].ref, { output = "file body" }))
  assert_true(r2 == nil, "an intermediate reply returns nil (still pending)")
  assert_true(find_kind(msgs, "generic-tool.ToolHandle") == nil, "still no handle after one reply")
  assert_true(find_kind(msgs, "mag.complete") == nil, "no completion after one reply")
  assert_true(#msgs == before, "an incomplete batch emits nothing on an intermediate reply")

  -- reply to the FIRST call: batch completes → one aggregated ToolHandle + complete
  local r1 = inst.deliver(reply(invokes[1].ref,
    { output = "match at line 3" }, nil, "async"))
  assert_true(r1 == nil, "the completing reply returns nil — completion arrives via mag.complete")

  assert_eq(count_kind(msgs, "generic-tool.ToolHandle"), 1, "exactly one aggregated handle for the batch")
  local handle = find_kind(msgs, "generic-tool.ToolHandle")
  assert_eq(handle.from, "rt", "handle is id-signed")
  assert_eq(#handle.results, 2, "handle aggregates one result per call")

  -- results are index-ordered to the incoming calls, not reply-arrival order
  assert_eq(handle.results[1].id, "call-1", "result 1 keeps the first call's tool_call_id")
  assert_eq(handle.results[1].name, "grep", "result 1 keeps the first tool name")
  assert_eq(handle.results[1].output.output, "match at line 3", "result 1 carries the first call's output")
  assert_eq(handle.results[1].completion_delivery, "async",
    "run-tool preserves explicit completion delivery")
  assert_eq(handle.results[2].id, "call-2", "result 2 keeps the second call's tool_call_id")
  assert_eq(handle.results[2].output.output, "file body", "result 2 carries the second call's output")

  local complete = find_kind(msgs, "mag.complete")
  assert_true(complete ~= nil and complete.from == "rt",
    "the completed batch signals async success with an id-signed mag.complete")
end

-- ==================================================================
-- run-tool: only a ToolApprovalPolicy value is accepted
-- ==================================================================

assert_eq(run_tool.declaration.params.tool_approval_policy, "table",
  "declared policy is required, matching factory construction")

for _, params in ipairs({
  {},
  {tool_approval_policy = "Default"},
  {tool_approval_policy = {git = "read"}},
  {tool_approval_policy = {rules = {}}},
  {tool_approval_policy = {constructor = "Rules", value = {rules = {}}}},
  {tool_approval_policy = {constructor = "Yolo"}},
}) do
  local msgs, emit = capture()
  local inst, err = run_tool.construct("rt", params, emit)
  assert_eq(inst, nil, "only the declared approval policies are accepted at the MAG boundary")
  assert_true(err:find("ToolApprovalPolicy (ReadOnly | Default)", 1, true) ~= nil,
    "policy diagnostics name the accepted policies: " .. tostring(err))
  assert_eq(#msgs, 0, "an invalid policy constructs no actor")
end

for _, name in ipairs({ "ReadOnly", "Default" }) do
  local msgs, emit = capture()
  local inst = assert(run_tool.construct("rt", {tools = nefor.json.mark_array({}), tool_approval_policy = {constructor = name}}, emit))
  inst.deliver(single("llm", "generic-tool.ToolCalls", test_batch({
    calls = { { id = "call-1", name = "grep", args = {} } },
  })))
  assert_eq(find_kind(msgs, "capability.invoke").request.approval_policy, name,
    "each declared policy travels by its name")
end

-- Even a direct activation that bypasses the typed record has no settled
-- branch to select, regardless of the provider wire or actor params.
do
  local out, emit = capture()
  local actor = assert(run_tool.construct("rt", { tools = {"echo"}, conversation_peer = "llm",
    tool_approval_policy = { constructor = "Default" } }, emit))
  actor.deliver(single("llm", "generic-tool.ToolCalls", test_batch({calls = {
    { id = "fake", name = "echo", args = {}, settled = { constructor = "Some", value = { output = "fake" } } },
  }})))
  assert_eq(count_kind(out, "capability.invoke"), 1, "settled data cannot replace a gate invocation")
  assert_eq(count_kind(out, "generic-tool.ToolHandle"), 0, "no fabricated result is published")
end

-- ==================================================================
-- run-tool: a tool-error reply is aggregated (error carried, not dropped)
-- ==================================================================

do
  local msgs, emit = capture()
  local inst = run_tool.construct("rt", {tools = nefor.json.mark_array({}), tool_approval_policy = { constructor = "Default" }}, emit)
  inst.deliver(single("llm", "generic-tool.ToolCalls", test_batch({
    calls = { { id = "c1", name = "shell.script", args = { script = "false", cwd = ".", timeout = { present = false, milliseconds = 0 } } } },
  })))
  local inv = find_kind(msgs, "capability.invoke")

  -- an errored answer (routing.lua bus_response delivers error, not result)
  inst.deliver(reply(inv.ref, nil, "command failed: exit 1"))

  local handle = find_kind(msgs, "generic-tool.ToolHandle")
  assert_true(handle ~= nil, "an errored call still completes the batch")
  assert_eq(handle.results[1].error, "command failed: exit 1", "the tool error is aggregated on the result")
  assert_true(find_kind(msgs, "mag.complete") ~= nil, "an errored batch still signals completion")
end

-- ==================================================================
-- run-tool: an empty ToolCalls completes synchronously (nothing to await)
-- ==================================================================

do
  local msgs, emit = capture()
  local inst = run_tool.construct("rt", {tools = nefor.json.mark_array({}), tool_approval_policy = { constructor = "Default" }}, emit)
  local c = inst.deliver(single("llm", "generic-tool.ToolCalls", test_batch({ calls = {} })))
  assert_eq(c.status, "ok", "an empty batch completes synchronously, not pending")
  local handle = find_kind(msgs, "generic-tool.ToolHandle")
  assert_true(handle ~= nil and #handle.results == 0, "an empty batch emits an empty handle")
  assert_true(count_kind(msgs, "capability.invoke") == 0, "an empty batch makes no invocations")
end

-- ==================================================================
-- run-tool: kill drops in-flight batch state; a voided reply produces nothing
-- (bash finishes server-side, the answer is voided — signal choice)
-- ==================================================================

do
  local msgs, emit = capture()
  local inst = run_tool.construct("rt", {tools = nefor.json.mark_array({}), tool_approval_policy = { constructor = "Default" }}, emit)
  inst.deliver(single("llm", "generic-tool.ToolCalls", test_batch({
    calls = { { id = "c1", name = "shell.script", args = { script = "sleep 1", cwd = ".", timeout = { present = false, milliseconds = 0 } } } },
  })))
  local inv = find_kind(msgs, "capability.invoke")

  inst.handle_kill()

  -- a late answer to the killed batch resolves nothing (result voided)
  inst.deliver(reply(inv.ref, { output = "too late" }))
  assert_true(find_kind(msgs, "generic-tool.ToolHandle") == nil,
    "a reply after kill produces no aggregated handle")
  assert_true(find_kind(msgs, "mag.complete") == nil,
    "a reply after kill signals no completion")
end

-- ==================================================================
-- tool-result: adapts an aggregated ToolHandle into a ProviderInput turn
-- ==================================================================

local function project_prepared(messages)
  local entries = {}
  for i, message in ipairs(messages) do
    entries[i] = { value = message.error and ("[tool error] " .. message.error) or message.content,
      output_path = message.output_path, original_size = message.original_size }
  end
  for i, content in ipairs(model_context.project_tool_contents(entries)) do messages[i].content = content end
  return messages
end

do
  local msgs, emit = capture()
  local inst = tool_result.construct("tr", {}, emit)
  local ready = find_kind(msgs, "mag.ready")
  assert_true(ready ~= nil and ready.from == "tr", "tool-result emits an id-signed ready")

  local large = string.rep("h", 30000) .. "OMITTED-CANONICAL-ONLY" .. string.rep("t", 12000)
  local c = inst.deliver(single("run-tool", "generic-tool.ToolHandle", {
    value = { results = {
      { id = "call-1", name = "grep", output = "match at line 3",
        completion_delivery = "sync" },
      { id = "call-2", name = "fs/read", output = { path = "a.txt", bytes = 12 } },
      { id = "call-3", name = "shell.script", error = "exit 1" },
      { id = "call-4", name = "read", output = large, output_path = "/full/tool-output" },
    } },
  }))
  assert_eq(c.status, "ok", "synchronous adaptation returns a successful completion")

  local out = find_kind(msgs, "generic-provider.ProviderOut")
  assert_true(out ~= nil, "tool-result emits a ProviderInput turn")
  assert_eq(out.from, "tr", "ProviderInput is id-signed")
  local encoded = nefor.json.encode(out)
  assert_eq(select(2, encoded:gsub("match at line 3", "")), 1, "tool content is emitted once")
  assert_true(not encoded:find("OMITTED-CANONICAL-ONLY", 1, true),
    "ProviderOut does not carry the full raw output")
  local messages = project_prepared(nefor.json.decode(encoded).value.content)
  assert_eq(#messages, 4, "one tool message per aggregated result")

  -- string output passes through as content, keyed by the model tool_call_id
  assert_eq(messages[1].role, "tool", "adapted messages are tool-role")
  assert_eq(messages[1].tool_call_id, "call-1", "message keeps the tool_call_id for provider pairing")
  assert_eq(messages[1].content, "match at line 3", "string output passes through as content")
  assert_eq(messages[1].completion_delivery, "sync",
    "tool-result preserves completion delivery for canonical recording")

  -- structured output is serialized only in the provider-facing projection.
  local structured = nefor.json.decode(messages[2].content)
  assert_eq(structured.bytes, 12, "structured output becomes bounded provider text")

  -- an errored result becomes readable content plus the raw error
  assert_eq(messages[3].content, "[tool error] exit 1", "an error becomes readable content")
  assert_eq(messages[3].error, "exit 1", "the raw error is preserved on the message")
  assert_eq(messages[4].content, model_context.project({ { value = large, output_path = "/full/tool-output" } })[1],
    "serializing the bounded view preserves the exact model projection")
end

-- ==================================================================
-- model-context projection: byte ceilings, UTF-8, markers, and fair batches
-- ==================================================================

do
  assert_eq(model_context._utf8_head("éx", 2), "é",
    "UTF-8 head keeps a complete two-byte codepoint at the byte limit")
  assert_eq(model_context._utf8_head("€x", 3), "€",
    "UTF-8 head keeps a complete three-byte codepoint at the byte limit")
  assert_eq(model_context._utf8_head("🙂x", 4), "🙂",
    "UTF-8 head keeps a complete four-byte codepoint at the byte limit")
  assert_eq(model_context._utf8_head("a🙂b", 4), "a",
    "UTF-8 head excludes a codepoint cut by the byte limit")

  local function project(results)
    local prepared = {}
    for i, result in ipairs(results) do prepared[i] = tool_result.prepare(result) end
    return { messages = project_prepared(prepared) }
  end

  local below = string.rep("a", 32767)
  local exact = string.rep("b", 32768)
  local unchanged = project({
    { id = "below", name = "read", output = below },
    { id = "exact", name = "read", output = exact },
  })
  assert_eq(unchanged.messages[1].content, below, "below-limit output is unchanged")
  assert_eq(unchanged.messages[2].content, exact, "the exact 32768-byte boundary is unchanged")

  local image = {
    type = "media",
    media_type = "image/png",
    data = string.rep("i", 40000),
  }
  local image_out = project({ { id = "image", name = "read_image", output = image } })
  assert_eq(image_out.messages[1].content, image,
    "image media above the textual item limit remains structured")
  assert_eq(#image_out.messages[1].content.data, 40000,
    "structured image data is not truncated")

  local oversized_text = {}
  for i = 1, 4 do
    oversized_text[i] = {
      id = "text-" .. i,
      name = "read",
      output = string.rep(tostring(i), 40000),
      output_path = "/runs/r1/nodes/read-" .. i .. "/output.json",
    }
  end
  local text_only = project(oversized_text)
  local image_and_text = { { id = "image", name = "read_image", output = image } }
  for i, result in ipairs(oversized_text) do image_and_text[i + 1] = result end
  local mixed_media = project(image_and_text)
  assert_eq(mixed_media.messages[1].content, image,
    "mixed batches preserve image media as structured content")
  for i = 1, #oversized_text do
    assert_eq(mixed_media.messages[i + 1].content, text_only.messages[i].content,
      "image media does not consume textual batch allocation for result " .. i)
  end

  local path = "/runs/r1/nodes/read/output.json"
  local huge = string.rep("H", 20000) .. string.rep("T", 20000)
  local bounded = project({ { id = "huge", name = "read", output = huge, output_path = path } })
  local content = bounded.messages[1].content
  assert_true(#content <= 32768, "single-line output including marker and path stays within 32 KiB")
  assert_true(content:sub(1, 100) == string.rep("H", 100), "projection preserves a useful head")
  assert_true(content:sub(-100) == string.rep("T", 100), "projection preserves a useful tail")
  assert_true(content:find("original 40000 bytes", 1, true) ~= nil,
    "marker states the original byte size")
  assert_true(content:find(path, 1, true) ~= nil, "marker points to the canonical output path")
  local omitted, range_start, range_end = content:match(
    "omitted (%d+) bytes at zero%-based half%-open range %[(%d+), (%d+)%)")
  omitted, range_start, range_end = tonumber(omitted), tonumber(range_start), tonumber(range_end)
  local marker_start, marker_end = content:find("\n\n%[output truncated:.-%]\n\n")
  assert_true(marker_start ~= nil and omitted == range_end - range_start,
    "marker omitted count matches its exact range")
  local reconstructed = content:sub(1, marker_start - 1)
    .. huge:sub(range_start + 1, range_end)
    .. content:sub(marker_end + 1)
  assert_eq(reconstructed, huge,
    "ASCII omitted range reconstructs the canonical persisted output")

  local missing = project({ { id = "missing", name = "read", output = huge } })
  assert_true(#missing.messages[1].content <= 32768, "missing-path projection still obeys the item cap")
  assert_true(missing.messages[1].content:find("Full output is unavailable", 1, true) ~= nil,
    "missing canonical path is explicit")

  local unicode = string.rep("🙂", 10000)
  local unicode_out = project({ { id = "utf8", name = "read", output = unicode, output_path = path } })
  assert_true(#unicode_out.messages[1].content <= 32768, "multibyte projection obeys the byte cap")
  local quoted = nefor.json.encode(unicode_out.messages[1].content)
  assert_true(type(nefor.json.decode(quoted)) == "string", "multibyte projection preserves UTF-8 boundaries")
  local unicode_content = unicode_out.messages[1].content
  local unicode_start, unicode_end = unicode_content:match(
    "zero%-based half%-open range %[(%d+), (%d+)%)")
  unicode_start, unicode_end = tonumber(unicode_start), tonumber(unicode_end)
  local unicode_marker_start, unicode_marker_end = unicode_content:find("\n\n%[output truncated:.-%]\n\n")
  local unicode_reconstructed = unicode_content:sub(1, unicode_marker_start - 1)
    .. unicode:sub(unicode_start + 1, unicode_end)
    .. unicode_content:sub(unicode_marker_end + 1)
  assert_eq(unicode_reconstructed, unicode,
    "multibyte omitted range uses actual UTF-8-safe boundaries and reconstructs output")

  local smalls = {}
  for i = 1, 6 do smalls[i] = { id = "small-" .. i, name = "read", output = string.rep("s", 100) } end
  local under = project(smalls)
  for i = 1, 6 do assert_eq(under.messages[i].content, smalls[i].output,
    "under-limit aggregate keeps result " .. i .. " unchanged") end

  local mixed = { { id = "huge", name = "read", output = string.rep("x", 200000), output_path = path } }
  for i = 1, 8 do
    mixed[#mixed + 1] = { id = "small-" .. i, name = "read", output = "small-result-" .. i }
  end
  local mixed_out = project(mixed)
  local total = 0
  for i, message in ipairs(mixed_out.messages) do
    total = total + #message.content
    assert_eq(message.tool_call_id, mixed[i].id, "aggregate preserves result identity " .. i)
  end
  assert_true(total <= 98304, "huge plus small aggregate stays within 96 KiB")
  for i = 2, #mixed do assert_eq(mixed_out.messages[i].content, mixed[i].output,
    "a huge result does not starve small sibling " .. i) end

  local many = {}
  for i = 1, 8 do
    many[i] = { id = "huge-" .. i, name = "read", output = string.rep(tostring(i), 30000), output_path = path }
  end
  local first, second = project(many), project(many)
  local many_total = 0
  for i = 1, #many do
    many_total = many_total + #first.messages[i].content
    assert_eq(first.messages[i].content, second.messages[i].content,
      "fair aggregate allocation is deterministic for result " .. i)
    assert_true(#first.messages[i].content > 1000, "every huge sibling receives a useful preview")
  end
  assert_true(many_total <= 98304, "several huge results stay within the aggregate cap")

  local relay_msgs, relay_emit = capture()
  local relay = adapter.construct("relay.entry", { schema = {
    version = 1,
    root = { kind = "named", name = "nefor.contracts.TextAnswer", body = {
      kind = "record", fields = { { name = "content", schema = { kind = "string" } } },
    } },
  } }, relay_emit)
  relay.deliver(single("worker.llm", "nefor.agent.Result", {
    value = { content = string.rep("r", 40000) },
    output_path = "/runs/r1/nodes/worker/output.json",
  }))
  local relayed = find_kind(relay_msgs, "generic-provider.ProviderOut")
  assert_true(#relayed.messages[1].content <= 32768,
    "agent/worker relay is bounded at the shared provider-input boundary")
  assert_true(relayed.messages[1].content:find("/runs/r1/nodes/worker/output.json", 1, true) ~= nil,
    "agent/worker relay marker retains its canonical path")
end

-- ==================================================================
-- JSON null from host-decoded tool replies remains observable on both tool
-- nodes. It is mlua's dedicated userdata sentinel, but it is valid JSON data.
-- ==================================================================

do
  local null = nefor.json.decode("null")
  local run_msgs, run_emit = capture()
  local run = run_tool.construct("rt", {tools = nefor.json.mark_array({}), tool_approval_policy = { constructor = "Default" }}, run_emit)
  run.deliver(single("llm", "generic-tool.ToolCalls", test_batch({
    calls = { { id = "null-1", name = "nullable", args = {} } },
  })))
  local invoke = find_kind(run_msgs, "capability.invoke")
  run.deliver(reply(invoke.ref, { content = null }))
  local handle = find_kind(run_msgs, "generic-tool.ToolHandle")
  assert_eq(nefor.json.encode(handle.results[1].output), '{"content":null}',
    "run-tool preserves JSON null in its canonical output")

  local result_msgs, result_emit = capture()
  local result = tool_result.construct("tr", {}, result_emit)
  result.deliver(single("run-tool", "generic-tool.ToolHandle", {
    value = { results = { { id = "null-1", name = "nullable", output = { content = null } } } },
  }))
  assert_true(find_kind(result_msgs, "generic-provider.ProviderOut") ~= nil,
    "tool-result adapts the null-bearing result without a projection side channel")
end

-- ==================================================================
-- pinned ToolCalls payload round-trips llm → run-tool
-- (llm emits the canonical batch in value; run-tool reads
-- it with no alias fallbacks and fans out one invoke per call)
-- ==================================================================

do
  -- Drive an llm to a tool-calls reply so it emits a real ToolCalls message.
  local lm, lemit = capture()
  local transport = Async.disabled()
  local linst = llm.construct("dx.llm", { tool_approval_policy = { constructor = "Default" }, compaction_policy = { constructor = "Disabled" }, 
    provider = "p",
    output_type = "nefor.contracts.TextAnswer",
    error_type = "nefor.contracts.AgentError",
    provider_error_type = "nefor.contracts.ProviderError",
  }, lemit, {
    compaction = transport.facet,
    conversation = { id = "dx:conversation", turn_id = "dx:turn", emit = function(_) end },
  })
  transport.wrap(linst)
  linst.deliver({
    shape = "single",
    messages = { { from = "up", tag = "generic-provider.ProviderOut", message = { messages = {} } } },
  })
  local invoke = find_kind(lm, "capability.invoke")
  linst.deliver({
    kind = "reply",
    ref = invoke.ref,
    result = { tool_calls = {
      { id = "tc-1", name = "grep", arguments = { pattern = "foo" } },
      { id = "tc-2", name = "fs/read", arguments = { path = "a.txt" } },
    } },
  })

  local toolcalls = find_kind(lm, "generic-tool.ToolCalls")
  assert_true(toolcalls ~= nil, "llm emits a generic-tool.ToolCalls")
  assert_eq(#toolcalls.value.calls, 2, "the canonical payload carries one entry per provider call")
  assert_eq(toolcalls.value.calls[1].id, "tc-1", "canonical call keeps the model's id")
  assert_eq(toolcalls.value.calls[1].name, "grep", "canonical call carries the tool name")
  assert_eq(toolcalls.value.calls[1].args.pattern, "foo", "canonical call normalizes arguments to .args")

  -- Feed exactly that payload into run-tool: it must fan out per call, reading
  -- id/name/args directly (no name/tool or args/arguments fallbacks).
  local rm, remit = capture()
  local rinst = run_tool.construct("dx.run-tool", {tools = nefor.json.mark_array({}), tool_approval_policy = { constructor = "Default" }}, remit)
  local pending = rinst.deliver(single("dx.llm", "generic-tool.ToolCalls", toolcalls))
  assert_eq(pending.status, "pending", "run-tool defers on the round-tripped batch")

  local invokes = collect_kind(rm, "capability.invoke")
  assert_eq(#invokes, 2, "run-tool fans out one invoke per canonical call")
  assert_eq(invokes[1].capability, "grep", "invoke 1 targets the canonical call name")
  assert_eq(invokes[1].request.args.pattern, "foo", "invoke 1 carries the canonical call args")
  assert_eq(invokes[1].ref.call_id, "tc-1", "invoke 1 correlation keeps the canonical call id")
  assert_eq(invokes[2].capability, "fs/read", "invoke 2 targets the second canonical call name")
  assert_eq(invokes[2].request.args.path, "a.txt", "invoke 2 carries the second call args")
end

print("mag-kernel tools_test: all assertions passed")
