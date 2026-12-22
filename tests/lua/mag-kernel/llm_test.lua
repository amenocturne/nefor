local tool_result = require("factories.tool-result")
-- tests/lua/mag-kernel/llm_test.lua — unit tests for the llm provider-boundary
-- factory (plugins/mag/lua/mag-kernel/factories/llm.lua).
--
-- Driven from executor/tests/example_mag_kernel_test.rs (installs the minimal
-- nefor.log surface, points package.path at plugins/mag/lua/mag-kernel/). Tests the
-- factory in isolation: a capturing `emit` stands in for the kernel outbound,
-- so no real provider, bus, or router is needed. Covers the task's factory-
-- level list: capability.invoke on a graph activation; tool-calls reply →
-- ToolCalls + mag.complete; no-tool-calls reply → typed Result + mag.complete;
-- provider-error reply → typed AgentError result; kill mid-flight → provider cancel
-- envelope; drain idle vs in-flight. Plus transcript seeding (params.history):
-- seed replays ahead of the round-1 activation, seed + accumulated turns stay
-- ordered across a tool round, malformed seeds fail construction with the
-- detail, and an absent seed is today's behavior.

local Registry = require("registry")
local llm = require("factories.llm")
local Async = dofile(package.searchpath("kinds", package.path):match("^(.*)/") .. "/../../../../tests/lua/mag-kernel/async_compaction_fixture.lua")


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

local function assert_json_safe(value, label)
  local encoded, err = nefor.json.encode(value)
  if not encoded then error((label or "value") .. " is not JSON-safe: " .. err, 2) end
  assert_true(type(encoded) == "string", "JSON conversion returns text")
end

-- Capturing emit sink standing in for the kernel's outbound. Some cases also
-- round-trip each emission through the host's JSON conversion seam so a Lua
-- string cannot hide an invalid UTF-8 diagnostic from the regression.
local function capture(json_safe)
  local out = {}
  return out, function(message)
    if json_safe then assert_json_safe(message, "emitted message") end
    out[#out + 1] = message
  end
end

local function find_kind(msgs, kind)
  for _, m in ipairs(msgs) do
    if m.kind == kind then return m end
  end
  return nil
end

local function find_last_kind(msgs, kind)
  for i = #msgs, 1, -1 do
    if msgs[i].kind == kind then return msgs[i] end
  end
  return nil
end

local function conversation(id, facts, json_safe)
  facts = facts or {}
  return {
    id = id .. ":conversation",
    turn_id = id .. ":turn",
    provenance = { actor_id = id, run_id = id .. ":run" },
    emit = function(fact)
      if json_safe then assert_json_safe(fact, "conversation fact") end
      facts[#facts + 1] = fact
    end,
  }, facts
end

local function conversation_messages(facts)
  local service = require("libs.conversation-manager.service").new()
  local writer = service:writer()
  for _, fact in ipairs(facts) do
    local appended, err = writer:append(fact)
    assert(appended, err and err.code)
  end
  local completed = {}
  for _, message in ipairs(service:reader():context(facts[1].conversation_id).messages) do
    if message.status == "completed" then
      message.name = message.tool_name
      completed[#completed + 1] = message
    end
  end
  return completed
end

local NO_POLICY = {}

local function with_contracts(params)
  local resolved = {
    output_type = "text-answer-id",
    error_type = "agent-error-id",
    provider_error_type = "provider-error-id",
    tool_approval_policy = { constructor = "Default" },
    -- Not a compaction test unless a case passes its own policy.
    compaction_policy = { constructor = "Disabled" },
  }
  for key, value in pairs(params or {}) do
    if value == NO_POLICY then resolved[key] = nil else resolved[key] = value end
  end
  return resolved
end

-- Construct an llm instance with a fresh capture. Consumes the ready confirm.
local function make(id, params, json_safe)
  local msgs, emit = capture(json_safe)
  local dependency, facts = conversation(id, nil, json_safe)
  local transport = Async.disabled()
  local instance = llm.construct(id, with_contracts(params), emit, { conversation = dependency, compaction = transport.facet })
  if instance then transport.wrap(instance) end
  return instance, msgs, facts
end

-- A graph activation carrying one ProviderInput message.
local function turn(message)
  return {
    shape = "single",
    messages = { { from = "upstream", tag = "generic-provider.ProviderOut", message = message } },
  }
end


do
  local reg = Registry.new()
  local decl, err = reg:register({ declaration = llm.declaration, construct = llm.construct })
  assert_true(decl ~= nil and err == nil, "llm factory registers cleanly")
  assert_eq(llm.declaration.inputs.provider_input, "generic-provider.ProviderOut",
    "declares a single generic-provider.ProviderOut input")

  local outs = {}
  for _, t in ipairs(llm.declaration.outputs) do outs[t] = true end
  assert_true(outs["generic-tool.ToolCalls"], "declares the ToolCalls exit")
  assert_true(outs["nefor.agent.Result"], "declares the typed agent result exit")

  local sigs = {}
  for _, s in ipairs(llm.declaration.signals) do sigs[s] = true end
  assert_true(sigs.kill and sigs.steer and not sigs.drain,
    "declares the kill and steer signals")
end

-- The first user activation keeps its typed value for model context while
-- carrying an explicit producer-owned presentation for transcript replay.
do
  local envelope = {
    mag_type = { version = 2, root = { kind = "named", name = "main.LeadInput" } },
    value = { prompt = "resume me" },
  }
  local instance, _, facts = make("display.llm", {
    provider = "p", authored_prompt = "resume me",
  })
  instance.deliver(turn({ messages = { { role = "user", content = envelope } } }))

  local started, chunk
  for _, fact in ipairs(facts) do
    if fact.kind == "message_started" and fact.role == "user" then started = fact end
    if fact.kind == "content_chunk_appended" and fact.chunk.kind == "structured" then
      chunk = fact.chunk
    end
  end
  assert_eq(started.authored_prompt, "resume me",
    "canonical user fact carries the original human-readable prompt")
  assert_eq(chunk.data.value.prompt, "resume me",
    "canonical content keeps the typed MAG value")
  assert_eq(chunk.data.mag_type.root.name, "main.LeadInput",
    "canonical content keeps the typed MAG descriptor")
end


do
  local instance, msgs = make("reader.llm", { provider = "p",
    tool_approval_policy = { constructor = "ReadOnly" } })
  instance.deliver(turn({ messages = { { role = "user", content = "look" } } }))
  assert_eq(find_last_kind(msgs, "capability.invoke").request.approval_policy, "ReadOnly",
    "the provider request names the agent's approval policy")
  for _, bad in ipairs({ NO_POLICY, { rules = {} }, { constructor = "Rules" } }) do
    local invalid, err = llm.construct("bad.llm",
      with_contracts({ provider = "p", tool_approval_policy = bad }), function() end, {})
    assert_eq(invalid, nil, "an agent without a valid approval policy cannot be constructed")
    assert_true(tostring(err):find("params.tool_approval_policy: expected a ToolApprovalPolicy (ReadOnly | Default)", 1, true) ~= nil,
      "and the error names what is missing: " .. tostring(err))
  end
end


do
  local instance, msgs, facts = make("lead.llm", { provider = "p" })
  instance.deliver(turn({ messages = { { role = "user", content = "first" } } }))
  local first = find_last_kind(msgs, "capability.invoke")
  assert_true(instance.handle_steer({ role = "user", content = "queued" }),
    "llm accepts a user steering message")
  instance.deliver({
    kind = "reply", ref = first.ref,
    result = { text = "current answer", finish_reason = "stop" },
  })

  assert_true(find_kind(msgs, "nefor.agent.Result") == nil,
    "a queued steer keeps the run open instead of finishing after the current answer")
  local second = find_last_kind(msgs, "capability.invoke")
  local history = conversation_messages(facts)
  assert_eq(history[1].content, "first", "original user message stays first")
  assert_eq(history[2].content, "current answer", "current assistant turn finishes before steer")
  assert_eq(history[3].content, "queued", "steer is the next user turn")
  assert_true(second.request.input == nil,
    "the next provider invocation does not duplicate canonical history")
end

do
  local instance, msgs, facts = make("lead-tools.llm", { provider = "p" })
  instance.deliver(turn({ messages = { { role = "user", content = "first" } } }))
  local first = find_last_kind(msgs, "capability.invoke")
  instance.handle_steer({ role = "user", content = "queued" })
  instance.deliver({
    kind = "reply", ref = first.ref,
    result = {
      text = "", finish_reason = "tool_calls",
      tool_calls = { { id = "call-1", name = "read", args = {} } },
    },
  })
  instance.deliver(turn({ value = { content = { tool_result.prepare({ id = "call-1", name = "read", output = "result" }) } } }))

  local second = find_last_kind(msgs, "capability.invoke")
  local history = conversation_messages(facts)
  assert_eq(history[#history - 1].role, "tool", "tool result precedes steering")
  assert_eq(history[#history].content, "queued", "steering is appended after tool results")
  assert_true(second.request.input == nil,
    "the continuation invocation stays thin")
end


do
  local instance, msgs, facts = make("docs-explorer.llm", {
    model = "opus",
    system = "Explore the codebase.",
    tools = { "fs/read", "grep" },
    provider = "chatgpt-provider",
    reasoning_effort = "high",
  })

  local ready = find_kind(msgs, "mag.ready")
  assert_true(ready ~= nil and ready.from == "docs-explorer.llm",
    "construction emits an id-signed ready confirm")

  local completion = instance.deliver(turn({ messages = {
    { role = "user", content = "prior turn" },
  } }))
  assert_eq(completion.status, "pending", "a provider turn defers completion")

  local inv = find_kind(msgs, "capability.invoke")
  assert_true(inv ~= nil, "emits a capability.invoke for the provider request")
  assert_eq(inv.from, "docs-explorer.llm", "capability.invoke is id-signed")
  assert_eq(inv.capability, "chatgpt-provider", "invokes the params-selected provider capability")
  assert_eq(inv.request.model, "opus", "request carries params.model")
  assert_eq(inv.request.tools[1], "fs/read", "request carries params.tools")
  assert_eq(inv.request.reasoning_effort, "high", "request carries the resolved reasoning effort")
  assert_true(inv.request.system == nil and inv.request.input == nil,
    "provider invocation contains metadata but no canonical conversation payload")
  local history = conversation_messages(facts)
  assert_eq(history[1].role, "system", "params.system becomes canonical context")
  assert_eq(history[1].content, "Explore the codebase.", "canonical system content is preserved")
  assert_eq(history[2].content, "prior turn", "the incoming turn becomes canonical context")
  assert_true(type(inv.ref) == "string" and inv.ref:find("@r1", 1, true) ~= nil,
    "factory mints a request-scoped correlation handle")
  assert_eq(inv.request.chat_id, nil, "provider requests carry no legacy chat_id")
end


do
  local instance, msgs = make("code-writer.llm", { provider = "p" })
  instance.deliver(turn({}))
  local invoke = find_kind(msgs, "capability.invoke")

  local completion = instance.deliver({
    kind = "reply",
    ref = invoke.ref,
    result = { tool_calls = { { name = "fs/read", arguments = { path = "x" } } } },
  })
  assert_eq(completion, nil, "the reply delivery returns nil (deferred success via emit)")

  local calls = find_kind(msgs, "generic-tool.ToolCalls")
  assert_true(calls ~= nil, "a reply with tool calls emits generic-tool.ToolCalls")
  assert_eq(calls.from, "code-writer.llm", "ToolCalls is id-signed")
  -- Canonical ToolCalls payload: { kind, from, value = { calls, request_local_tools } }.
  -- The provider boundary normalizes the native shape (name/arguments) here.
  assert_eq(calls.value.calls[1].name, "fs/read", "ToolCalls carries a canonical call name")
  assert_eq(calls.value.calls[1].args.path, "x", "the provider arguments are normalized to .args")
  assert_true(calls.tool_calls == nil, "the raw provider tool_calls field is not surfaced")
  assert_true(find_kind(msgs, "mag.complete") ~= nil, "deferred success signalled with mag.complete")
  assert_true(find_kind(msgs, "nefor.agent.Result") == nil,
    "no terminal result when tool calls are present")
end

-- malformed tool arguments are quarantined and corrected in-model

local function count_kind(messages, kind)
  local count = 0
  for _, message in ipairs(messages) do
    if message.kind == kind then count = count + 1 end
  end
  return count
end

for _, case in ipairs({
  { label = "empty", arguments = "", diagnostic = "was empty" },
  { label = "malformed", arguments = "{\"path\":", diagnostic = "malformed JSON" },
  { label = "string", arguments = '"path"', diagnostic = "JSON string" },
  { label = "number", arguments = "42", diagnostic = "JSON number" },
  { label = "null", arguments = "null", diagnostic = "JSON null" },
  { label = "array", arguments = "[]", diagnostic = "JSON array" },
}) do
  local instance, msgs, facts = make("invalid-" .. case.label .. ".llm", {
    provider = "p",
  })
  instance.deliver(turn({ messages = { { role = "user", content = "inspect" } } }))
  local first = find_last_kind(msgs, "capability.invoke")
  instance.deliver({ kind = "reply", ref = first.ref, result = {
    finish_reason = "tool_calls",
    tool_calls = { { id = "call-bad", name = "read_file", arguments = case.arguments } },
  } })
  assert_true(find_kind(msgs, "generic-tool.ToolCalls") == nil,
    case.label .. " arguments never leave the provider boundary as executable calls")
  local second = find_last_kind(msgs, "capability.invoke")
  assert_true(second ~= first, case.label .. " arguments trigger another provider completion")
  local history = conversation_messages(facts)
  local feedback = history[#history]
  assert_eq(feedback.role, "system", "runtime correction feedback is system context")
  assert_true(feedback.content:find("not executed", 1, true) ~= nil,
    "correction states that the call was not executed")
  assert_true(feedback.content:find(case.diagnostic, 1, true) ~= nil,
    case.label .. " correction includes diagnostic " .. case.diagnostic .. ": " .. feedback.content)
  assert_true(feedback.content:find("call-bad", 1, true) ~= nil
      and feedback.content:find("read_file", 1, true) ~= nil,
    "correction identifies the attempted call")
  for _, message in ipairs(history) do
    assert_true(#message.tool_calls == 0,
      "quarantined malformed calls never enter canonical assistant history")
  end
end

do
  local instance, msgs, facts = make("valid-object.llm", { provider = "p" })
  instance.deliver(turn({ messages = { { role = "user", content = "inspect" } } }))
  instance.deliver({ kind = "reply", ref = find_last_kind(msgs, "capability.invoke").ref,
    result = { tool_calls = {
      { id = "empty-object", name = "zero", arguments = "{}" },
      { id = "required-object", name = "read", arguments = '{"path":"x"}' },
    } } })
  local calls = find_kind(msgs, "generic-tool.ToolCalls")
  assert_true(calls ~= nil and #calls.value.calls == 2, "JSON objects proceed to normal tool handling")
  assert_eq(calls.value.calls[2].args.path, "x", "object strings decode before tool execution")
  local history = conversation_messages(facts)
  assert_eq(history[#history].tool_calls[1].arguments ~= nil, true,
    "valid calls remain canonical and replayable")
end

do
  local instance, msgs, facts = make("mixed-invalid.llm", { provider = "p" })
  instance.deliver(turn({ messages = { { role = "user", content = "inspect" } } }))
  instance.deliver({ kind = "reply", ref = find_last_kind(msgs, "capability.invoke").ref,
    result = { tool_calls = {
      { id = "valid", name = "read", arguments = { path = "x" } },
      { id = "invalid", name = "write", arguments = "" },
    } } })
  assert_true(find_kind(msgs, "generic-tool.ToolCalls") == nil,
    "a mixed batch is atomic and executes no calls when one call is invalid")
  for _, message in ipairs(conversation_messages(facts)) do
    assert_true(#message.tool_calls == 0, "the entire malformed batch is quarantined from history")
  end
end

do
  local instance, msgs = make("bounded-invalid.llm", {
    provider = "p",
  })
  instance.deliver(turn({ messages = { { role = "user", content = "inspect" } } }))
  local first = find_last_kind(msgs, "capability.invoke")
  instance.deliver({ kind = "reply", ref = first.ref,
    result = { tool_calls = { { id = "bad-1", name = "read", arguments = "" } } } })
  local second = find_last_kind(msgs, "capability.invoke")
  instance.deliver({ kind = "reply", ref = second.ref,
    result = { tool_calls = { { id = "bad-2", name = "read", arguments = "[]" } } } })
  assert_eq(count_kind(msgs, "capability.invoke"), 3,
    "repeated malformed calls continue without a correction bound")
  assert_true(find_kind(msgs, "nefor.agent.Result") == nil,
    "malformed tool calls do not settle as a terminal agent error")
end


do
  local instance, msgs = make("code-writer.llm", { provider = "p" })
  instance.deliver(turn({}))
  local invoke = find_kind(msgs, "capability.invoke")

  instance.deliver({
    kind = "reply",
    ref = invoke.ref,
    result = { text = "done", text_answer = { text = "done" } },
  })

  local final = find_kind(msgs, "nefor.agent.Result")
  assert_true(final ~= nil, "a reply without tool calls emits a typed result")
  assert_eq(final.semantic_type_id, nil, "raw result has no routed identity")
  assert_eq(final.value.constructor, "Ok", "result selects Ok")
  assert_eq(final.value.value, "done", "TextAnswer result carries the provider text")
  assert_true(find_kind(msgs, "mag.complete") ~= nil, "deferred success signalled with mag.complete")
  assert_true(find_kind(msgs, "generic-tool.ToolCalls") == nil,
    "no ToolCalls when the result has none")

  -- An empty tool_calls array is not "tool calls present" — classifies as final.
  local i2, m2 = make("x.llm", { provider = "p" })
  i2.deliver(turn({}))
  i2.deliver({ kind = "reply", ref = find_kind(m2, "capability.invoke").ref, result = { tool_calls = {}, text = "hi" } })
  assert_true(find_kind(m2, "nefor.agent.Result") ~= nil,
    "an empty tool_calls array classifies as a terminal result")
end


do
  local instance, msgs, facts = make("agent.llm", { provider = "p" })
  instance.deliver(turn({ messages = { { role = "user", content = "list the repo" } } }))
  local r1 = find_kind(msgs, "capability.invoke")
  assert_true(r1.ref:find("@r1", 1, true) ~= nil,
    "the first activation mints @r1, not a continued counter")
  assert_eq(#conversation_messages(facts), 1, "round 1 records the seed turn once")

  instance.deliver({
    kind = "reply",
    ref = r1.ref,
    result = {
      text = "",
      finish_reason = "tool_calls",
      tool_calls = { { id = "call-1", name = "list_dir", arguments = { path = "." } } },
    },
  })

  -- The tool result comes back as the next ProviderInput turn (tool-result.lua).
  instance.deliver(turn({ value = { content = { tool_result.prepare({ id = "call-1", name = "list_dir", output = "dir-listing" }) } } }))
  local r2
  for _, m in ipairs(msgs) do
    if m.kind == "capability.invoke" and m ~= r1 then r2 = m end
  end
  assert_true(r2 ~= nil, "round 2 emits a second capability.invoke")
  assert_true(r2.ref:find("@r2", 1, true) ~= nil,
    "round 2 mints @r2 — one increment per activation")

  -- Each round runs on a fresh provider chat, so the request must replay the
  -- WHOLE conversation: [user, assistant(tool_calls), tool]. A request carrying
  -- only the tool result is exactly what a real provider rejects ("tool message
  -- without preceding tool_calls") — the session-27c60892 r4 failure.
  local replay = conversation_messages(facts)
  assert_eq(#replay, 3, "round 2 reads the whole canonical transcript")
  assert_eq(replay[1].role, "user", "transcript starts with the seed turn")
  assert_eq(replay[1].content, "list the repo", "the seed turn is verbatim")
  assert_eq(replay[2].role, "assistant", "the model's tool-call turn is recorded")
  assert_eq(replay[2].tool_calls[1].id, "call-1", "the recorded call keeps the model's id")
  assert_eq(replay[2].tool_calls[1].name, "list_dir",
    "the recorded call keeps its universal tool name")
  assert_eq(replay[2].tool_calls[1].arguments.path, ".",
    "canonical arguments stay structured")
  assert_eq(replay[3].role, "tool", "the tool result follows the call")
  assert_eq(replay[3].tool_call_id, "call-1", "the tool result pairs with the call id")
  assert_eq(replay[3].content, "dir-listing", "one logical tool message reaches canonical provider context")
  assert_eq(#replay, 3, "the provider-context boundary does not duplicate value.content")
  assert_true(r2.request.input == nil,
    "round 2 does not replay the transcript on the bus")
end


do
  local seed = {
    { role = "user", content = "what is the plan?" },
    { role = "assistant", content = "step one, then step two." },
  }
  local instance, msgs, facts = make("turn.llm", {
    provider = "p",
    system = "You are the lead.",
    history = seed,
  })
  instance.deliver(turn({ messages = { { role = "user", content = "do step one" } } }))

  local inv = find_kind(msgs, "capability.invoke")
  local sent = conversation_messages(facts)
  assert_eq(#sent, 4, "round 1 records system, seed, and activation once")
  assert_eq(sent[1].role, "system", "the authored system message leads canonical context")
  assert_eq(sent[1].content, "You are the lead.", "the system message is verbatim")
  assert_eq(sent[2].role, "user", "seed message 1 follows the system message")
  assert_eq(sent[2].content, "what is the plan?", "seed message 1 is verbatim")
  assert_eq(sent[3].role, "assistant", "seed message 2 follows in order")
  assert_eq(sent[3].content, "step one, then step two.", "seed message 2 is verbatim")
  assert_eq(sent[4].role, "user", "the activation turn comes after the whole seed")
  assert_eq(sent[4].content, "do step one", "the activation turn is verbatim")

  -- System precedence: params.system and params.history are orthogonal
  -- authored inputs. Both become canonical messages in their original order.
  assert_true(inv.request.system == nil and inv.request.input == nil,
    "authored context stays out of the provider invocation")
  local i2, _, f2 = make("sys.llm", {
    provider = "p",
    system = "from params",
    history = { { role = "system", content = "from seed" } },
  })
  i2.deliver(turn({ messages = { { role = "user", content = "go" } } }))
  local authored = conversation_messages(f2)
  assert_eq(authored[1].content, "from params",
    "params.system remains the first authored system message")
  assert_eq(authored[2].role, "system",
    "the system-role seed entry remains a system message")
  assert_eq(authored[2].content, "from seed",
    "the seed's system content is untouched")
end


do
  local instance, msgs, facts = make("turn.llm", {
    provider = "p",
    history = {
      { role = "user", content = "earlier question" },
      {
        role = "assistant",
        content = "",
        tool_calls = { { id = "call-0", type = "function", ["function"] = { name = "grep", arguments = "{\"q\":\"x\"}" } } },
      },
      { role = "tool", tool_call_id = "call-0", name = "grep", content = "earlier result" },
      { role = "assistant", content = "earlier answer" },
    },
  })
  instance.deliver(turn({ messages = { { role = "user", content = "new question" } } }))
  local r1 = find_kind(msgs, "capability.invoke")
  assert_eq(#conversation_messages(facts), 5,
    "round 1 records seed (4) + activation (1) canonically")

  instance.deliver({
    kind = "reply",
    ref = r1.ref,
    result = {
      text = "",
      finish_reason = "tool_calls",
      tool_calls = { { id = "call-1", name = "list_dir", arguments = { path = "." } } },
    },
  })
  instance.deliver(turn({ value = { content = { tool_result.prepare({ id = "call-1", name = "list_dir", output = "dir-listing" }) } } }))

  local r2
  for _, m in ipairs(msgs) do
    if m.kind == "capability.invoke" and m ~= r1 then r2 = m end
  end
  local replay = conversation_messages(facts)
  assert_eq(#replay, 7, "round 2 sees seed + accumulated canonical turns")
  assert_eq(replay[1].content, "earlier question", "the seed prefix still leads")
  assert_eq(replay[2].tool_calls[1].id, "call-0", "the seeded tool-call turn survives verbatim")
  assert_eq(replay[3].tool_call_id, "call-0", "the seeded tool result stays paired")
  assert_eq(replay[4].content, "earlier answer", "the seeded final answer stays in place")
  assert_eq(replay[5].content, "new question", "the first live turn follows the seed")
  assert_eq(replay[6].role, "assistant", "the accumulated tool-call turn is recorded after it")
  assert_eq(replay[6].tool_calls[1].id, "call-1", "the live call keeps the model's id")
  assert_eq(replay[7].tool_call_id, "call-1", "the live tool result closes the sequence")
  assert_true(r2.request.input == nil,
    "the accumulated transcript remains outside the provider invocation")
end


do
  local instance, msgs, facts = make("turn.llm", {
    provider = "p",
    history = {
      { role = "user", content = "earlier question" },
      { role = "assistant", content = "earlier answer" },
    },
  })
  instance.deliver(turn({ messages = { { role = "user", content = "new question" } } }))
  local r1 = find_kind(msgs, "capability.invoke")
  instance.deliver({
    kind = "reply",
    ref = r1.ref,
    result = {
      text = "",
      finish_reason = "tool_calls",
      tool_calls = { { id = "call-1", name = "list_dir", arguments = { path = "." } } },
    },
  })
  instance.deliver(turn({ value = { content = { tool_result.prepare({ id = "call-1", name = "list_dir", output = "dir-listing" }) } } }))
  local r2
  for _, m in ipairs(msgs) do
    if m.kind == "capability.invoke" and m ~= r1 then r2 = m end
  end
  instance.deliver({ kind = "reply", ref = r2.ref, result = { text = "the answer" } })

  local final = find_kind(msgs, "nefor.agent.Result")
  assert_true(final ~= nil, "the run ends in a typed result")
  assert_eq(final.transcript_delta, nil, "typed result carries no transcript reconstruction data")
  assert_eq(facts[1].kind, "created", "the logical actor conversation is explicit")
  assert_eq(facts[#facts].kind, "turn_completed", "the turn closes at final output")
  local started, exchanges, results = 0, 0, 0
  for _, fact in ipairs(facts) do
    if fact.kind == "message_started" then started = started + 1 end
    if fact.kind == "tool_exchange_started" then exchanges = exchanges + 1 end
    if fact.kind == "tool_result_recorded" then results = results + 1 end
  end
  assert_eq(started, 6,
    "seed and live user, assistant-call, tool, and answer messages are canonical facts")
  assert_eq(exchanges, 1, "the provider tool call becomes one canonical exchange")
  assert_eq(results, 1, "the matching tool result settles that exchange")

  local i2, m2, f2facts = make("plain.llm", { provider = "p" })
  i2.deliver(turn({ messages = { { role = "user", content = "go" } } }))
  i2.deliver({ kind = "reply", ref = find_kind(m2, "capability.invoke").ref, result = { text = "done" } })
  local f2 = find_kind(m2, "nefor.agent.Result")
  assert_eq(f2.transcript_delta, nil, "unseeded turns also rely on canonical facts")
  assert_eq(f2facts[#f2facts].kind, "turn_completed", "unseeded turn closes")
end


do
  local instance, msgs, facts = make("stream.llm", { provider = "p", model = "opus" })
  instance.deliver(turn({ messages = { { role = "user", content = "go" } } }))
  instance.handle_observation({ binding = "transcript", value = {
    kind = "reasoning", text = "thinking",
  } })
  instance.handle_observation({ binding = "transcript", value = {
    kind = "assistant", text = "answer",
  } })
  instance.deliver({
    kind = "reply",
    ref = find_kind(msgs, "capability.invoke").ref,
    result = { text = "answer", model = "opus", duration_ms = 42, usage = { output_tokens = 2 } },
  })

  local chunks, assistant_starts = {}, 0
  for _, fact in ipairs(facts) do
    if fact.kind == "message_started" and fact.role == "assistant" then
      assistant_starts = assistant_starts + 1
    elseif fact.kind == "content_chunk_appended" then
      chunks[#chunks + 1] = fact.chunk
    end
  end
  assert_eq(assistant_starts, 1, "stream and terminal result share one assistant message")
  assert_eq(chunks[#chunks - 1].kind, "reasoning", "reasoning is canonical before terminal")
  assert_eq(chunks[#chunks].kind, "text", "visible text is canonical before terminal")
  local terminal = facts[#facts]
  assert_eq(terminal.kind, "turn_completed", "streaming turn has one terminal fact")
  assert_eq(terminal.detail.result.duration_ms, 42, "terminal timing metadata is preserved")
  assert_eq(terminal.detail.result.model, "opus", "terminal model metadata is preserved")
end

do
  local instance, msgs, facts = make("retry-stream.llm", { provider = "p" })
  instance.deliver(turn({ messages = { { role = "user", content = "go" } } }))
  instance.handle_observation({ binding = "transcript", value = {
    kind = "assistant", text = "provisional",
  } })
  instance.handle_observation({ binding = "conversation", value = {
    kind = "attempt_discarded", attempt = 1, failure_kind = "body_read",
  } })
  instance.handle_observation({ binding = "conversation", value = {
    kind = "retry_decision", retry = true, message = "connection reset",
  } })
  instance.handle_observation({ binding = "transcript", value = {
    kind = "assistant", text = "replacement",
  } })
  instance.deliver({
    kind = "reply",
    ref = find_kind(msgs, "capability.invoke").ref,
    result = { text = "replacement", finish_reason = "stop" },
  })

  local starts, discarded, retries = 0, 0, 0
  for _, fact in ipairs(facts) do
    if fact.kind == "message_started" and fact.role == "assistant" then
      starts = starts + 1
    elseif fact.kind == "message_interrupted" and fact.visibility == "discarded" then
      discarded = discarded + 1
    elseif fact.kind == "retry_started" then
      retries = retries + 1
    end
  end
  assert_eq(starts, 2, "replacement output starts a fresh assistant message")
  assert_eq(discarded, 1, "the failed provider attempt becomes audit-only")
  assert_eq(retries, 1, "the retry decision remains a canonical fact")
  assert_eq(facts[#facts].kind, "turn_completed", "the replacement attempt completes the turn")
end

do
  local instance, msgs, facts = make("retry-native-tools.llm", { provider = "p" })
  instance.deliver(turn({ messages = { { role = "user", content = "research" } } }))
  instance.handle_observation({ binding = "conversation", value = {
    kind = "tool_execution_started", tool_call_id = "web-stable", name = "web_search",
    arguments = { action = "search", query = "provisional" },
  } })
  instance.handle_observation({ binding = "conversation", value = {
    kind = "attempt_discarded", attempt = 1, failure_kind = "body_read",
  } })
  instance.handle_observation({ binding = "conversation", value = {
    kind = "retry_decision", retry = true, message = "connection reset",
  } })
  instance.handle_observation({ binding = "conversation", value = {
    kind = "tool_execution_started", tool_call_id = "web-stable", name = "web_search",
    arguments = { action = "search", query = "replacement" },
  } })
  instance.handle_observation({ binding = "conversation", value = {
    kind = "tool_execution_completed", tool_call_id = "web-stable", name = "web_search",
    arguments = { action = "search", query = "replacement" },
    result = { status = "completed" },
  } })
  instance.deliver({
    kind = "reply", ref = find_kind(msgs, "capability.invoke").ref,
    result = { text = "answer" },
  })

  local discarded_messages, errors, results = 0, 0, 0
  for _, fact in ipairs(facts) do
    if fact.kind == "message_interrupted" and fact.visibility == "discarded" then
      discarded_messages = discarded_messages + 1
    elseif fact.kind == "tool_error_recorded" then
      errors = errors + 1
    elseif fact.kind == "tool_result_recorded" then
      results = results + 1
    end
  end
  assert_eq(count_kind(facts, "tool_exchange_started"), 2,
    "replacement attempt starts a fresh exchange even when the provider reuses its stable id")
  assert_eq(discarded_messages, 1, "the provisional native exchange is audit-only")
  assert_eq(errors, 1, "the provisional open exchange settles before discard")
  assert_eq(results, 1, "the replacement exchange settles normally")
  assert_true(find_kind(msgs, "tool.invoke") == nil,
    "neither attempt creates a duplicate local invocation")
end

do
  local instance, msgs, facts = make("native-tools.llm", { provider = "p" })
  instance.deliver(turn({ messages = { { role = "user", content = "research" } } }))
  instance.handle_observation({ binding = "conversation", value = {
    kind = "tool_execution_started", tool_call_id = "web-1", name = "web_search",
    arguments = { action = "search" },
  } })
  instance.handle_observation({ binding = "conversation", value = {
    kind = "tool_execution_started", tool_call_id = "web-1", name = "web_search",
    arguments = { query = "partial" },
  } })
  instance.handle_observation({ binding = "conversation", value = {
    kind = "tool_execution_completed", tool_call_id = "web-1", name = "web_search",
    arguments = { action = "search", query = "final query" },
    result = { status = "completed" },
  } })
  instance.handle_observation({ binding = "conversation", value = {
    kind = "tool_execution_completed", tool_call_id = "web-1", name = "web_search",
    arguments = { action = "search", query = "duplicate" },
    result = { status = "completed" },
  } })
  instance.handle_observation({ binding = "conversation", value = {
    kind = "tool_execution_completed", tool_call_id = "web-2", name = "web_search",
    arguments = { action = "open_page", url = "https://example.invalid" },
    result = { status = "completed" },
  } })
  local provider_context = {
    provider = "chatgpt", format = "chatgpt.responses.output_items.v1",
    artifact = { items = { { type = "web_search_call", opaque = "sealed" } } },
  }
  instance.deliver({
    kind = "reply", ref = find_kind(msgs, "capability.invoke").ref,
    result = { text = "answer", provider_context = provider_context },
  })

  assert_eq(count_kind(facts, "tool_exchange_started"), 2,
    "start and done-only native calls each create one canonical exchange")
  assert_eq(count_kind(facts, "tool_call_fragment_appended"), 2,
    "each native call records final arguments once")
  assert_eq(count_kind(facts, "tool_call_completed"), 2,
    "duplicate native terminal observations do not duplicate call completion")
  assert_eq(count_kind(facts, "tool_result_recorded"), 2,
    "duplicate native terminal observations do not duplicate results")
  assert_eq(count_kind(facts, "tool_error_recorded"), 0,
    "successful native calls record no tool error")
  local first_call
  local completion_context
  for _, fact in ipairs(facts) do
    if fact.kind == "tool_call_completed" and fact.call.tool_call_id == "web-1" then
      first_call = fact.call
    elseif fact.kind == "message_completed" and fact.provider_context ~= nil then
      completion_context = fact.provider_context
    end
  end
  assert_eq(first_call.arguments.query, "final query",
    "terminal sanitized arguments replace partial start arguments")
  assert_eq(completion_context.artifact.items[1].opaque, "sealed",
    "opaque provider context remains unchanged on the private message completion")
  assert_true(find_kind(msgs, "generic-tool.ToolCalls") == nil,
    "provider-executed observations never become executable ToolCalls")
  assert_true(find_kind(msgs, "tool.invoke") == nil,
    "provider-executed observations never invoke a graph tool")
end

do
  local instance, msgs, facts = make("native-failed.llm", { provider = "p" }, true)
  instance.deliver(turn({ messages = { { role = "user", content = "research" } } }))
  local diagnostic = string.rep("a", 159) .. "é" .. " beyond the bound"
  instance.handle_observation({ binding = "conversation", value = {
    kind = "tool_execution_failed", tool_call_id = "web-failed", name = "web_search",
    arguments = { action = "find_in_page", pattern = "needle" },
    error = diagnostic,
  } })
  instance.deliver({
    kind = "reply", ref = find_kind(msgs, "capability.invoke").ref,
    result = { text = "fallback answer" },
  })
  assert_eq(count_kind(facts, "tool_exchange_started"), 1,
    "failed done-only observation synthesizes one canonical start")
  assert_eq(count_kind(facts, "tool_call_completed"), 1,
    "failed native execution still completes the canonical call")
  assert_eq(count_kind(facts, "tool_error_recorded"), 1,
    "failed native execution settles once as a canonical tool error")
  local recorded_error
  for _, fact in ipairs(facts) do
    if fact.kind == "tool_error_recorded" then recorded_error = fact.error end
  end
  assert_eq(recorded_error, string.rep("a", 159) .. "é…",
    "multibyte diagnostics truncate on a character boundary")
  assert_eq(facts[#facts].kind, "turn_completed",
    "a multibyte provider error still reaches terminal canonical settlement")
  assert_true(find_kind(msgs, "generic-tool.ToolCalls") == nil,
    "failed provider execution also bypasses the executable tool graph")
end

do
  local instance, _, facts = make("native-killed.llm", { provider = "p" })
  instance.deliver(turn({ messages = { { role = "user", content = "research" } } }))
  instance.handle_observation({ binding = "conversation", value = {
    kind = "tool_execution_started", tool_call_id = "web-open", name = "web_search",
    arguments = { action = "search", query = "unfinished" },
  } })
  instance.handle_kill()

  assert_eq(count_kind(facts, "tool_exchange_started"), 1,
    "kill preserves the single started exchange")
  assert_eq(count_kind(facts, "tool_call_completed"), 1,
    "kill completes an open native call before message interruption")
  assert_eq(count_kind(facts, "tool_error_recorded"), 1,
    "kill settles an open native call exactly once")
  local error_index, message_index, turn_index
  for index, fact in ipairs(facts) do
    if fact.kind == "tool_error_recorded" then error_index = index end
    if fact.kind == "message_interrupted" then message_index = index end
    if fact.kind == "turn_interrupted" then turn_index = index end
  end
  assert_true(error_index < message_index and message_index < turn_index,
    "kill records the tool interruption before message and turn terminal facts")
end

do
  local instance, msgs, facts = make("native-open-completion.llm", { provider = "p" })
  instance.deliver(turn({ messages = { { role = "user", content = "research" } } }))
  instance.handle_observation({ binding = "conversation", value = {
    kind = "tool_execution_started", tool_call_id = "web-open", name = "web_search",
    arguments = { action = "search", query = "unfinished" },
  } })
  instance.deliver({
    kind = "reply", ref = find_kind(msgs, "capability.invoke").ref,
    result = { text = "answer after incomplete native call" },
  })
  assert_eq(count_kind(facts, "tool_call_completed"), 1,
    "provider completion completes an otherwise open native call")
  assert_eq(count_kind(facts, "tool_error_recorded"), 1,
    "provider completion settles an otherwise open native call as interrupted")
end

do
  local instance, _, facts = make("native-interrupted.llm", { provider = "p" })
  instance.deliver(turn({ messages = { { role = "user", content = "research" } } }))
  instance.handle_observation({ binding = "conversation", value = {
    kind = "tool_execution_started", tool_call_id = "web-open", name = "web_search",
    arguments = { action = "search", query = "unfinished" },
  } })
  instance.handle_observation({ binding = "conversation", value = {
    kind = "interrupted", message = "provider request cancelled",
  } })
  assert_eq(count_kind(facts, "tool_error_recorded"), 1,
    "provider interruption settles each open native call once")
  assert_eq(facts[#facts].kind, "turn_interrupted",
    "provider interruption records the turn terminal only after tool settlement")
end

do
  local instance, msgs, facts = make("reasoning-only.llm", { provider = "p" })
  instance.deliver(turn({ messages = { { role = "user", content = "go" } } }))
  instance.handle_observation({ binding = "transcript", value = {
    kind = "reasoning", text = "waiting for asynchronous work",
  } })

  local before_reply = #facts
  instance.handle_observation({ binding = "transcript", value = {
    kind = "assistant", text = "",
  } })
  assert_eq(#facts, before_reply,
    "an empty intermediate observation does not settle the stream")

  instance.deliver({
    kind = "reply",
    ref = find_kind(msgs, "capability.invoke").ref,
    result = { text = "", finish_reason = "stop" },
  })

  local assistant_message_id
  local completed = false
  for _, fact in ipairs(facts) do
    if fact.kind == "message_started" and fact.role == "assistant" then
      assistant_message_id = fact.message_id
    elseif fact.kind == "message_completed" and fact.message_id == assistant_message_id then
      completed = true
    end
  end
  assert_true(completed,
    "the terminal provider reply closes a reasoning-only streamed message")
  assert_eq(facts[#facts].kind, "turn_completed",
    "the terminal provider reply closes the reasoning-only turn")
  local final = find_kind(msgs, "nefor.agent.Result")
  assert_eq(final.value.constructor, "Ok", "the empty terminal answer selects Ok")
  assert_eq(final.value.value, "", "the empty terminal answer remains empty")
end

do
  local instance, msgs, facts = make("reasoning-error.llm", { provider = "p" })
  instance.deliver(turn({ messages = { { role = "user", content = "go" } } }))
  instance.handle_observation({ binding = "transcript", value = {
    kind = "reasoning", text = "partial reasoning",
  } })
  instance.handle_observation({ binding = "conversation", value = {
    kind = "tool_execution_started", tool_call_id = "web-failure", name = "web_search",
    arguments = { action = "search", query = "unfinished" },
  } })
  instance.deliver({
    kind = "reply",
    ref = find_kind(msgs, "capability.invoke").ref,
    error = "provider disconnected",
  })

  assert_eq(count_kind(facts, "tool_error_recorded"), 1,
    "provider request failure settles an open native exchange exactly once")
  local interrupted = false
  for _, fact in ipairs(facts) do
    if fact.kind == "message_interrupted" then interrupted = true end
  end
  assert_true(interrupted,
    "a terminal provider failure interrupts its open streamed message")
  assert_eq(facts[#facts].kind, "turn_completed",
    "the typed provider error can settle after interrupting the stream")
  assert_true(find_kind(msgs, "nefor.agent.Result") ~= nil,
    "the provider failure remains a typed agent result")
end

do
  local instance, msgs, facts = make("observed-usage.llm", {
    provider = "p", provider_options = { service_tier = "fast" },
  })
  instance.deliver(turn({ messages = { { role = "user", content = "go" } } }))
  instance.handle_observation({ binding = "conversation", value = {
    kind = "usage", prompt_tokens = 544105, input_tokens = 544105,
    completion_tokens = 22, output_tokens = 22, total_tokens = 544127,
    context_input_tokens = 105, cache_read_input_tokens = 50, reasoning_tokens = 7,
    input_tokens_include_cache_read = true, provider = "chatgpt",
    billing_components_complete = true, aggregate_totals_exact = true,
    billing_components = {
      { usage_available = true, input_tokens = 271999, output_tokens = 7, cache_read_input_tokens = 20,
        reasoning_tokens = 2, input_tokens_include_cache_read = true,
        service_tier = "standard" },
      { usage_available = true, input_tokens = 272001, output_tokens = 11, cache_read_input_tokens = 30,
        cache_write_input_tokens = 0, reasoning_tokens = 4,
        input_tokens_include_cache_read = true, service_tier = "priority" },
      { usage_available = true, input_tokens = 105, output_tokens = 4, cache_read_input_tokens = 0,
        cache_write_input_tokens = 17, reasoning_tokens = 1,
        input_tokens_include_cache_read = true, service_tier = "priority" },
    },
    model = "observed-model", duration_ms = 50,
  } })
  instance.deliver({
    kind = "reply",
    ref = find_kind(msgs, "capability.invoke").ref,
    result = { text = "done" },
  })

  local created = facts[1]
  assert_eq(created.provenance.provider_options.service_tier, "fast",
    "requested service tier is retained as canonical request provenance")
  local completed
  for _, fact in ipairs(facts) do
    if fact.kind == "message_completed" then completed = fact end
  end
  assert_eq(completed.usage.cache_read_input_tokens, 50,
    "normalized cache evidence reaches canonical message completion")
  assert_eq(completed.usage.reasoning_tokens, 7)
  assert_eq(completed.usage.input_tokens_include_cache_read, true)
  assert_eq(completed.usage.billing_components_complete, true)
  assert_eq(#completed.usage.billing_components, 3,
    "every provider request reaches the canonical message completion")
  assert_eq(completed.usage.billing_components[1].input_tokens, 271999,
    "pricing evidence retains the request below the 272k boundary")
  assert_eq(completed.usage.billing_components[1].service_tier, "standard")
  assert_eq(completed.usage.billing_components[1].cache_write_input_tokens, nil,
    "an absent cache-write count remains absent")
  assert_eq(completed.usage.billing_components[2].input_tokens, 272001,
    "pricing evidence retains the request above the 272k boundary")
  assert_eq(completed.usage.billing_components[2].service_tier, "priority")
  assert_eq(completed.usage.billing_components[2].cache_write_input_tokens, 0,
    "an explicit zero cache-write count remains present")
  assert_eq(completed.usage.billing_components[3].cache_write_input_tokens, 17,
    "a nonzero cache-write count remains present")
  assert_eq(completed.usage.service_tier, nil,
    "mixed request tiers are not flattened into false aggregate evidence")
  local terminal = facts[#facts]
  assert_eq(terminal.kind, "turn_completed", "observed usage reaches the terminal fact")
  assert_eq(terminal.detail.usage.input_tokens, 544105,
    "aggregate provider prompt usage is preserved for operation statistics")
  assert_eq(terminal.detail.usage.output_tokens, 22,
    "aggregate provider completion usage is preserved with the input count")
  assert_eq(terminal.detail.usage.context_input_tokens, 105,
    "final-request context usage crosses the MAG provider boundary unchanged")
  assert_eq(terminal.detail.usage.cache_read_input_tokens, 50)
  assert_eq(terminal.detail.usage.reasoning_tokens, 7)
  assert_eq(terminal.detail.usage.input_tokens_include_cache_read, true)
  assert_eq(terminal.detail.usage.provider, "chatgpt")
  assert_eq(terminal.detail.usage.billing_components[1].service_tier, "standard")
  assert_eq(terminal.detail.usage.billing_components[2].service_tier, "priority")
  assert_eq(terminal.detail.usage.billing_components[2].cache_write_input_tokens, 0)
  assert_eq(terminal.detail.usage.billing_components[3].cache_write_input_tokens, 17)
  assert_eq(terminal.detail.usage.cache_write_input_tokens, nil,
    "an incomplete aggregate cache-write total remains absent")
  assert_eq(terminal.detail.model, "observed-model", "usage observation preserves the model")
end

do
  local instance, msgs, facts = make("structured-tool.llm", { provider = "p" })
  instance.deliver(turn({ messages = { { role = "user", content = "inspect" } } }))
  instance.deliver({ kind = "reply", ref = find_kind(msgs, "capability.invoke").ref,
    result = { tool_calls = { { id = "call-1", name = "inspect", args = {} } } } })
  instance.deliver(turn({ value = { content = { tool_result.prepare({ id = "call-1", name = "inspect",
    output = { type = "media", media_type = "image/png", data = "aGVsbG8=" },
  }) } } }))
  local exchange, completed_call, tool_message, recorded_result
  for _, fact in ipairs(facts) do
    if fact.kind == "tool_exchange_started" then
      exchange = fact
    elseif fact.kind == "tool_call_completed" then
      completed_call = fact.call
    elseif fact.kind == "message_started" and fact.role == "tool" then
      tool_message = fact
    elseif fact.kind == "tool_result_recorded" then
      recorded_result = fact.result
    end
  end
  assert_eq(exchange.tool_call_id, "call-1", "the provider call id remains external correlation data")
  assert_true(exchange.exchange_id ~= exchange.tool_call_id,
    "the manager-owned exchange id is distinct from the provider call id")
  assert_eq(completed_call.tool_call_id, "call-1", "the completed call keeps raw correlation")
  assert_eq(tool_message.tool_call_id, "call-1", "the tool message names the call it answers")
  assert_eq(tool_message.name, "inspect", "the tool message keeps its universal tool name")
  local structured = conversation_messages(facts)[3].content
  assert_eq(structured.media_type, "image/png", "structured media content is preserved")
  assert_eq(structured.data, "aGVsbG8=", "structured media keeps the data")
  assert_eq(recorded_result.data, "aGVsbG8=", "the exchange result stays structured")
end

do
  local instance, msgs, facts = make("reused.llm", {
    provider = "provider-with-an-internal-id",
    conversation_context = {
      messages = { { role = "user", content = "manager history" } },
      history_length = 1,
      watermark = "manager-watermark",
      compaction = { opaque = true },
    },
    context_artifact = { legacy = true },
  })

  instance.deliver(turn({ messages = { { role = "user", content = "first firing" } } }))
  local first_request = find_last_kind(msgs, "capability.invoke")
  assert_true(first_request.request.conversation_context == nil,
    "MAG never forwards a duplicate manager conversation projection")
  assert_true(first_request.request.context_artifact == nil and first_request.request.input == nil,
    "removed provider context compatibility fields are never forwarded")
  instance.deliver({ kind = "reply", ref = first_request.ref, result = { text = "first answer" } })

  instance.deliver(turn({ messages = { { role = "user", content = "second firing" } } }))
  local second_request = find_last_kind(msgs, "capability.invoke")
  instance.deliver({ kind = "reply", ref = second_request.ref, result = { text = "second answer" } })

  local turns, turn_ids, event_ids, message_ids = 0, {}, {}, {}
  for _, fact in ipairs(facts) do
    assert_true(not fact.event_id:find("provider%-with%-an%-internal%-id"),
      "provider identity never enters canonical event identity")
    assert_true(not event_ids[fact.event_id], "event ids remain unique across firings")
    event_ids[fact.event_id] = true
    if fact.kind == "turn_started" then
      turns = turns + 1
      turn_ids[fact.turn_id] = true
    elseif fact.kind == "message_started" then
      assert_true(not message_ids[fact.message_id], "message ids remain unique across firings")
      message_ids[fact.message_id] = true
    end
  end
  local distinct_turns = 0
  for _ in pairs(turn_ids) do distinct_turns = distinct_turns + 1 end
  assert_eq(turns, 2, "a long-lived actor records every independent firing")
  assert_eq(distinct_turns, 2, "each firing receives a distinct stable turn identity")
  assert_eq(facts[#facts].kind, "turn_completed", "the second firing is not dropped after the first terminal")
end

do
  local msgs, emit = capture()
  local facts = {}
  local transport = Async.disabled()
  local instance = assert(llm.construct("lead.llm", with_contracts({ provider = "p" }), emit, {
    compaction = transport.facet,
    conversation = {
      id = "root-conversation",
      root_id = "root-conversation",
      is_root = true,
      turn_id = "lead-run-1",
      provenance = { run_id = "lead-run-1", actor_id = "lead.llm" },
      emit = function(fact) facts[#facts + 1] = fact end,
    },
  }))
  transport.wrap(instance)
  instance.deliver(turn({ messages = { { role = "user", content = "go" } } }))
  instance.deliver({ kind = "reply", ref = find_kind(msgs, "capability.invoke").ref,
    result = { text = "done" } })
  assert_eq(facts[1].kind, "turn_started", "manager-created root starts directly with its turn")
  for _, fact in ipairs(facts) do
    assert_eq(fact.conversation_id, "root-conversation", "root identity is explicit")
    assert_eq(fact.turn_id, "lead-run-1", "root turn is run-correlated")
    assert_eq(fact.run_id, "lead-run-1", "every root fact carries run correlation")
  end
end


do
  local _, emit = capture()

  local inst, err = llm.construct("bad.llm", with_contracts({ provider = "p", history = "not a list" }), emit)
  assert_true(inst == nil, "a non-table params.history does not construct")
  assert_true(err:find("params.history", 1, true) ~= nil and err:find("string", 1, true) ~= nil,
    "the error names params.history and the offending type")

  local i2, e2 = llm.construct("bad.llm", with_contracts({ provider = "p", history = { role = "user", content = "x" } }), emit)
  assert_true(i2 == nil, "a single message passed instead of a list does not construct")
  assert_true(e2:find("not a map", 1, true) ~= nil, "the error explains the array requirement")

  local i3, e3 = llm.construct("bad.llm", with_contracts({ provider = "p", history = { { role = "user" }, "loose string" } }), emit)
  assert_true(i3 == nil, "a non-table entry does not construct")
  assert_true(e3:find("params.history[2]", 1, true) ~= nil, "the error points at the offending index")

  local i4, e4 = llm.construct("bad.llm", with_contracts({ provider = "p", history = { { content = "no role" } } }), emit)
  assert_true(i4 == nil, "an entry without a role does not construct")
  assert_true(e4:find("missing a role", 1, true) ~= nil, "the error names the missing role")

  local i5, e5 = llm.construct("bad.llm", with_contracts(
    { provider = "p", history = { { role = "assistant", tool_calls = "call-1" } } }), emit)
  assert_true(i5 == nil, "a non-array tool_calls does not construct")
  assert_true(e5:find("tool_calls", 1, true) ~= nil, "the error names the malformed tool_calls")
end


do
  local plain, pm, pfacts = make("plain.llm", { provider = "p", model = "opus" })
  plain.deliver(turn({ messages = { { role = "user", content = "go" } } }))
  local pi = find_kind(pm, "capability.invoke")
  local plain_history = conversation_messages(pfacts)
  assert_eq(#plain_history, 1, "no seed: round 1 records the activation turn alone")
  assert_eq(plain_history[1].content, "go", "the activation turn is verbatim")
  assert_true(pi.ref:find("@r1", 1, true) ~= nil, "no seed: the round counter starts at @r1")

  local empty, _, efacts = make("empty.llm", { provider = "p", model = "opus", history = {} })
  empty.deliver(turn({ messages = { { role = "user", content = "go" } } }))
  local empty_history = conversation_messages(efacts)
  assert_eq(#empty_history, #plain_history,
    "an empty seed records the same message count as no seed")
  assert_eq(empty_history[1].content, plain_history[1].content,
    "an empty seed records the same content as no seed")

  -- The seed is copied, not aliased: mutating the caller's table after
  -- construct does not bleed into the replayed transcript.
  local caller_seed = { { role = "user", content = "seeded" } }
  local aliased, _, afacts = make("alias.llm", { provider = "p", history = caller_seed })
  caller_seed[2] = { role = "user", content = "injected later" }
  aliased.deliver(turn({ messages = { { role = "user", content = "go" } } }))
  assert_eq(#conversation_messages(afacts), 2,
    "post-construct mutation of the caller's seed table does not reach the transcript")
end


do
  local instance, msgs = make("agent.llm", { provider = "p" })
  instance.deliver(turn({ messages = { { role = "user", content = "go" } } }))
  local invoke = find_kind(msgs, "capability.invoke")

  instance.deliver({
    kind = "reply",
    ref = invoke.ref,
    result = { text = "", finish_reason = "error", error = "HTTP 400: boom" },
  })

  local failed = find_kind(msgs, "nefor.agent.Result")
  assert_true(failed ~= nil, "a finish_reason error emits a typed result")
  assert_eq(failed.semantic_type_id, nil, "raw error has no routed identity")
  assert_eq(failed.value.constructor, "Error", "the result selects Error")
  assert_eq(failed.value.value.reason.constructor, "ProviderError", "the error identifies its provider cause")
  assert_eq(failed.value.value.reason.value.message, "HTTP 400: boom",
    "the typed failure threads the provider's detail")
  assert_true(find_kind(msgs, "mag.complete") ~= nil, "the computed AgentError completes normally")

  -- A detail-less provider error still carries a readable failure.
  local i2, m2 = make("x.llm", { provider = "p" })
  i2.deliver(turn({}))
  i2.deliver({
    kind = "reply",
    ref = find_kind(m2, "capability.invoke").ref,
    result = { text = "", finish_reason = "error" },
  })
  local f2 = find_kind(m2, "nefor.agent.Result")
  assert_true(f2 ~= nil and type(f2.value.value.reason.value.message) == "string"
      and #f2.value.value.reason.value.message > 0,
    "a detail-less provider error still names the failure")
end


do
  local _, emit = capture()
  local inst, err = llm.construct("naked.llm", with_contracts({}), emit)
  assert_true(inst == nil, "an llm with no params.provider does not construct")
  assert_true(type(err) == "string" and err:find("provider", 1, true) ~= nil,
    "the construction error names the missing provider requirement")

  -- An empty-string provider is likewise rejected (not a valid capability name).
  local i2, e2 = llm.construct("naked2.llm", with_contracts({ provider = "" }), emit)
  assert_true(i2 == nil and type(e2) == "string", "an empty provider string also fails construction")

  -- Registry construction propagates the same nil + error (init.lua's
  -- set_construct then logs it and never binds, so the actor never readies).
  local reg = Registry.new()
  reg:register({ declaration = llm.declaration, construct = llm.construct })
  local rinst, rerr = reg:construct("llm", "r.llm", with_contracts({}), emit, {})
  assert_true(rinst == nil and type(rerr) == "string" and rerr:find("provider", 1, true) ~= nil,
    "registry:construct forwards the missing-provider error")
end


do
  local instance, msgs = make("code-writer.llm", { provider = "p" })
  instance.deliver(turn({}))
  local invoke = find_kind(msgs, "capability.invoke")

  instance.deliver({ kind = "reply", ref = invoke.ref, error = "provider timed out" })

  local failed = find_kind(msgs, "nefor.agent.Result")
  assert_true(failed ~= nil, "a provider error in the reply emits a typed result")
  assert_eq(failed.semantic_type_id, nil, "raw provider error has no routed identity")
  assert_eq(failed.value.constructor, "Error", "provider error selects Error")
  assert_eq(failed.value.value.reason.constructor, "ProviderError", "provider cause is typed")
  assert_eq(failed.value.value.reason.value.message, "provider timed out",
    "the failure carries the provider error")
  assert_true(find_kind(msgs, "mag.complete") ~= nil,
    "a computed AgentError completes the actor normally")
end


do
  local instance, msgs = make("docs-explorer.llm", { provider = "chatgpt-provider" })
  instance.deliver(turn({}))
  local invoke = find_kind(msgs, "capability.invoke")

  instance.handle_kill()

  assert_true(find_kind(msgs, "tool.cancel") == nil,
    "the provider boundary never emits generated-id cancellation")

  local i2, m2 = make("idle.llm", { provider = "p" })
  i2.handle_kill()
  assert_true(find_kind(m2, "tool.cancel") == nil, "kill while idle emits no cancel")

  -- A late reply after kill is ignored (pending was cleared).
  instance.deliver({ kind = "reply", ref = invoke.ref, result = { text = "late" } })
  assert_true(find_kind(msgs, "nefor.agent.Result") == nil,
    "a reply arriving after kill produces no output")
end

-- Selection changes at the next provider round, not at conversation creation.
package.path = _repo_root .. "/examples/nefor-agent/?.lua;" .. package.path
local stock = require("runtime.mag-stock-turn")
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
  local receive = stock(function(node, deps)
    return node.new(function(body)
      if same_turn and body.provider == "q" and (body.kind == "conversation.provider.invoke.request"
          or body.kind == "conversation.compaction.prepare.request") then
        assert_eq(count_kind(recorded, "generation_pair_selected"), 1, "preflight and invoke wait for pair receipt")
      end
      commands[#commands + 1] = json.decode(json.encode(body))
    end, deps)
  end, { projection = require("libs.model-context").new(require("libs.model-context-policy")), catalog = { read = { name = "read", owner = "files", description = "Read",
    parameters = { type = "object" }, execution = { kind = "routed" } } } })
  local params = { provider = "p", model = "old", conversation_id = cid, tools = { "read" },
    live_report = false, model_profile = { present = false, value = "" },
    reasoning_effort = { present = true, value = "low" }, tool_approval_policy = { constructor = "Default" },
    compaction_policy = { constructor = "Thresholds", value = { soft_percent = 60, step_percent = 10, hard_percent = 90 } } }
  local accepted, compact
  local function manager(body)
    runtime.receive_msg({ origin = "step", payload = json.encode({ type = "event", from = "mag-stock-turn", ts = "test", body = body }) })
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
      settlement = { constructor = "Returned", value = json.decode("null") } }}) },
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
    runtime.receive_msg({ origin = "step", payload = json.encode({ type = "event", from = "mag-stock-turn", ts = "test", body = body }) })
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
    receive = stock(function(node, deps)
      return node.new(function(body) commands[#commands + 1] = json.decode(json.encode(body)) end, deps)
    end, { projection = require("libs.model-context").new(require("libs.model-context-policy")), catalog = {} })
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
