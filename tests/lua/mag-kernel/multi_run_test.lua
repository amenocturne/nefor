-- tests/lua/mag-kernel/multi_run_test.lua — concurrent run contexts
-- (plugins/mag/lua/mag-kernel/init.lua, the full kernel entry). Driven from
-- executor/tests/example_mag_kernel_test.rs, whose nefor stub queues
-- `nefor.emit` bodies into the global `__emitted` array.
--
-- The contract under test (docs/ir.md, Run contexts): each begin_run creates
-- an isolated context — inventory, routing, correlations — so
--   (a) two concurrent runs of the SAME program construct their actors
--       independently and a second run starting mid-first-run resets nothing;
--   (b) wire ids are run-scoped (`r<K>/cap-<n>` correlation ids,
--       `r<K>/<actor>@r<seq>` chat handles) and bus responses resolve to the
--       right run's context, in any order;
--   (c) every kernel→control-plane event carries run_id;
--   (d) kills scope to their run: killing one run's actor leaves the same id
--       alive in the other run, and drops only that run's correlations;
--   (e) run-context teardown after complete (end_run) reaps that run only;
--   (f) begin_run under a NEW session_id reaps stale contexts from the
--       previous session (kill handlers run — the llm's provider-cancel
--       reaches the bus with its run-scoped chat handle);
--   (g) a duplicate live run_id rejects;
--   (h) logical hierarchy is published before actor lifecycle and invalid
--       duplicate paths reject without changing the run.

package.loaded["output-persistence"] = require("libs.output-persistence")
local kernel = require("init")

-- ------------------------------------------------------------------
-- assert helpers
-- ------------------------------------------------------------------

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

local function starts_with(s, prefix)
  return type(s) == "string" and s:sub(1, #prefix) == prefix
end

-- ------------------------------------------------------------------
-- emitted-wire helpers (the harness stub queues nefor.emit into __emitted)
-- ------------------------------------------------------------------

-- Drive the canonical owner while retaining every wire event for run-isolation assertions.
local service = require("libs.conversation-manager.service").new()
local manager = require("libs.conversation-manager.runtime").build({
  service=service, json=nefor.json, now=function() return "t" end,
  replay_active=function()return false end,
  emit=function(payload)
    local body=nefor.json.decode(payload).body
    __emitted[#__emitted+1]=body
    kernel.canonical_event("conversation-manager",body)
  end,
})

local function drain_emitted()
  local out = {}
  local cursor = 1
  while cursor <= #__emitted do
    local body = __emitted[cursor]
    out[#out+1] = body
    cursor = cursor + 1
    if body.kind == "conversation.compaction.prepare.request" then
      kernel.canonical_event(body.provider,{kind="conversation.compaction.prepared",
        provider=body.provider,request_id=body.request_id,
        outcome={kind="Ready",capability={kind="supported"}}})
    elseif body.kind and body.kind:match("^conversation%.") then
      manager.receive_msg({origin="mag",payload=nefor.json.encode({type="event",from="mag",body=body})})
    end
    kernel.pump_commands()
  end
  for i = #__emitted, 1, -1 do __emitted[i] = nil end
  return out
end

local function filter(bodies, pred)
  local out = {}
  for _, b in ipairs(bodies) do
    if pred(b) then out[#out + 1] = b end
  end
  return out
end

local function by_kind(bodies, kind)
  return filter(bodies, function(b) return b.kind == kind end)
end

-- ------------------------------------------------------------------
-- The program selects the llm's final-answer output structurally.
-- ------------------------------------------------------------------

local function program(with_tools)
  local function array(values) return nefor.json.mark_array(values) end
  local function named(name) return {kind="named",name=name,arguments=array({})} end
  local provider_input = named("nefor.contracts.ProviderInput")
  local text_answer = named("nefor.contracts.TextAnswer")
  local agent_error = named("nefor.contracts.AgentError")
  local tool_calls = named("nefor.wire.ToolCalls")
  local result_type = {kind="adt",name="core.types.Result",
    arguments=array({agent_error,text_answer}),constructors=array({
      {name="Error",payload=agent_error},{name="Ok",payload=text_answer},
    })}
  local function endpoint(id)
    return {constructor="ActorEndpoint",value={id=id}}
  end
  local function port(wire, descriptor)
    return {endpoint=endpoint("agent"),type=descriptor,
      type_id=nefor.semantic_type.id(descriptor),wire=wire}
  end
  local input = port("generic-provider.ProviderOut", provider_input)
  local result = port("nefor.agent.Result", result_type)
  local graph = {
    actors = {
      {
        id = "agent",
        factory = "llm",
        type_arguments = {result_type},
        params = { tool_approval_policy = { constructor = "Default" }, compaction_policy = { constructor = "Disabled" },  model = "m", provider = "prov", system = "answer",
          output_type = "text-answer-id", error_type = "agent-error-id",
          provider_error_type = "provider-error-id" },
        evidence={version=2,identity="nefor.factory.llm",arguments={result_type},input=provider_input,output=result_type},
        input=input,
        outputs={port("generic-tool.ToolCalls",tool_calls),result},
      },
    },
    routes = {},
    messages = {
      {to=input,transforms={},semantic_type=provider_input,semantic_type_id=nefor.semantic_type.id(provider_input),content={
        kind="generic-provider.ProviderOut",
        value={messages={{role="user",content="hi"}}},
        semantic_value={messages={{role="user",content="hi"}}},
        messages={{role="user",content="hi"}},
      }},
    },
    kills = {},
    nodes = { { path = { "agent" }, members = { "agent" } } },
    result = {from={type=result_type,type_id=nefor.semantic_type.id(result_type),
      leaves={{port=result,steps={}}},through={}}},
  }
  if with_tools then
    local tool_input = port("generic-tool.ToolCalls", tool_calls)
    local handle_type = named("nefor.wire.ToolHandle")
    local output = port("generic-tool.ToolHandle", handle_type)
    tool_input.endpoint, output.endpoint = endpoint("executor"), endpoint("executor")
    graph.actors[2] = { id = "executor", factory = "run-tool", type_arguments = {},
      evidence = {version=2,identity="nefor.factory.run-tool",arguments={},input=tool_calls,output=handle_type},
      params = { tools = array({"read"}), tool_approval_policy = { constructor = "Default" } },
      input = tool_input, outputs = { output },
    }
    graph.routes[1] = { id = "calls", from = graph.actors[1].outputs[1], to = tool_input, transforms = {} }
    graph.nodes[2] = { path = { "executor" }, members = { "executor" } }
  end
  return graph
end

-- Begin + start one run; returns the emitted bodies of the start turn.
local function launch(run_id, session_id, with_tools)
  local begun = kernel.begin_run({ run_id = run_id, run_name = run_id, session_id = session_id })
  assert_true(begun.ok, run_id .. " begins: " .. tostring(begun.error))
  local res = kernel.start(run_id, program(with_tools))
  assert_true(res.ok, run_id .. " starts: " .. tostring(res.error))
  return drain_emitted()
end

-- The single provider-class tool.invoke in a batch of emitted bodies.
local function the_invoke(bodies, label)
  local invokes = by_kind(bodies, "tool.invoke")
  assert_eq(#invokes, 1, label .. ": exactly one provider invoke on the wire")
  return invokes[1]
end

-- ==================================================================
-- (a)+(b)+(c) two concurrent runs of the same program
-- ==================================================================

drain_emitted()

local a_wire = launch("run-A", "s1")
local a_invoke = the_invoke(a_wire, "run-A")
assert_true(starts_with(a_invoke.id, "r1/cap-"),
  "run-A correlation id is scope-prefixed; got " .. tostring(a_invoke.id))
assert_eq(a_invoke.args.chat_id, nil, "run-A carries no legacy chat handle")
assert_eq(a_invoke.args.conversation_id, "s1/run-A/turns/run-A/actors/agent",
  "run-A carries its actor conversation identity")
assert_eq(#by_kind(a_wire, "mag.run_started"), 1, "run-A run_started emitted")
local declarations = by_kind(a_wire, "mag.nodes_declared")
assert_eq(#declarations, 1, "run-A logical hierarchy is declared")
assert_eq(declarations[1].nodes[1].path[1], "agent", "logical path is preserved")
assert_true(declarations[1].observation_seq
    < by_kind(a_wire, "mag.actor_spawned")[1].observation_seq,
  "logical hierarchy precedes actor lifecycle")
assert_eq(by_kind(a_wire, "mag.run_started")[1].run_id, "run-A",
  "run_started carries run_id")
for _, e in ipairs(by_kind(a_wire, "mag.actor_spawned")) do
  assert_eq(e.run_id, "run-A", "actor_spawned carries run_id")
end
for _, e in ipairs(by_kind(a_wire, "mag.actor_ready")) do
  assert_eq(e.run_id, "run-A", "actor_ready carries run_id")
end
-- The activity pair rides the same run-stamped channel: the agent went busy
-- at its first activation (and stays busy while its provider invoke pends).
assert_true(#by_kind(a_wire, "mag.actor_busy") >= 1, "actor_busy emitted at activation")
for _, e in ipairs(by_kind(a_wire, "mag.actor_busy")) do
  assert_eq(e.run_id, "run-A", "actor_busy carries run_id")
end
for _, e in ipairs(by_kind(a_wire, "mag.actor_idle")) do
  assert_eq(e.run_id, "run-A", "actor_idle carries run_id")
end
assert_eq(#by_kind(a_wire, "mag.modification_applied"), 1,
  "run-A initial modification applied")
assert_eq(by_kind(a_wire, "mag.modification_applied")[1].run_id, "run-A",
  "modification_applied carries run_id")

local string_type = { kind = "primitive", name = "String" }
local delta_types = { [nefor.semantic_type.id(string_type)] = string_type }
local duplicate_node = kernel.apply("run-A", {
  types = delta_types, actors = {}, messages = {}, kills = {},
  nodes = { { path = { "agent" }, members = {} } },
})
assert_true(not duplicate_node.ok, "a duplicate full logical path rejects")
assert_true(tostring(duplicate_node.error):find("duplicate logical node path", 1, true) ~= nil,
  "duplicate path rejection is precise: " .. tostring(duplicate_node.error))
local duplicate_wire = drain_emitted()
assert_eq(#by_kind(duplicate_wire, "mag.nodes_declared"), 0,
  "a rejected hierarchy is never published")
assert_eq(#by_kind(duplicate_wire, "mag.modification_rejected"), 1,
  "logical validation uses the ordinary rejection event")

-- Second run of the SAME program, mid-first-run.
local b_wire = launch("run-B", "s1")
local b_invoke = the_invoke(b_wire, "run-B")
assert_true(starts_with(b_invoke.id, "r2/cap-"),
  "run-B correlation id carries its own scope; got " .. tostring(b_invoke.id))
assert_eq(b_invoke.args.chat_id, nil, "run-B carries no legacy chat handle")
assert_eq(b_invoke.args.conversation_id, "s1/run-B/turns/run-B/actors/agent",
  "run-B carries its actor conversation identity")
assert_true(a_invoke.args.conversation_id ~= b_invoke.args.conversation_id,
  "concurrent actor conversations have distinct identities")

-- run-B starting did NOT reset run-A: its actors are still alive, fresh
-- spawn/ready events fired for run-B (no duplicate-alive degradation), and
-- run-A saw no kill.
assert_eq(kernel.state_of("run-A", "agent"), "alive", "run-A agent survives run-B start")
assert_eq(kernel.state_of("run-B", "agent"), "alive", "run-B agent constructs independently")
assert_eq(#by_kind(b_wire, "mag.actor_spawned"), 1, "run-B spawns its own constellation")
assert_eq(#by_kind(b_wire, "mag.actor_killed"), 0, "run-B start kills nothing")

-- ==================================================================
-- (b cont.) responses resolve to the right run, out of order: answer B first
-- ==================================================================

local owner = kernel.bus_response({ id = b_invoke.id, result = { text = "answer-B" } })
assert_eq(owner, "run-B", "run-B's correlation resolves to run-B's context")
local b_done = drain_emitted()
local b_complete = by_kind(b_done, "mag.run_complete")
assert_eq(#b_complete, 1, "run-B completes")
assert_eq(b_complete[1].run_id, "run-B", "run_complete carries run_id")

local rc_b = kernel.take_run_complete("run-B")
assert_true(rc_b ~= nil, "run-B terminal capture is set")
assert_eq(rc_b.result.value.constructor, "Ok", "run-B selects Ok")
assert_eq(rc_b.result.value.value, "answer-B", "run-B's typed result is run-B's answer")
assert_true(kernel.take_run_complete("run-A") == nil,
  "run-A is still in flight — B's completion is not A's")

-- ==================================================================
-- (e) teardown after complete: end_run reaps run-B only
-- ==================================================================

assert_true(kernel.end_run("run-B", "run_complete"), "run-B context existed")
local b_teardown = drain_emitted()
local b_killed = {}
for _, e in ipairs(by_kind(b_teardown, "mag.actor_killed")) do
  assert_eq(e.run_id, "run-B", "teardown kills are stamped with run-B")
  assert_eq(e.reason, "run_complete",
    "post-complete teardown kills carry reason run_complete")
  b_killed[e.id] = true
end
assert_true(b_killed["agent"], "run-B's leftovers are reaped")
assert_true(kernel.context("run-B") == nil, "run-B context dropped")
assert_eq(kernel.state_of("run-A", "agent"), "alive", "run-A untouched by run-B teardown")

-- ==================================================================
-- (d) kills scope to their run
-- ==================================================================

local c_wire = launch("run-C", "s1")
local c_invoke = the_invoke(c_wire, "run-C")

-- Kill run-A's agent (mid-flight: it holds an open provider request).
local applied = kernel.apply("run-A", {
  types = delta_types, actors = {}, messages = {}, nodes = {}, kills = { "agent" },
})
assert_true(applied.ok, "kill applies to run-A")
local a_kill_wire = drain_emitted()
local a_killed = by_kind(a_kill_wire, "mag.actor_killed")
assert_eq(#a_killed, 1, "one actor killed")
assert_eq(a_killed[1].run_id, "run-A", "the kill event is run-A's")
assert_eq(a_killed[1].reason, "modification",
  "a kill entry in an applied modification carries reason modification")
-- Routing consumes the dying actor's correlation and emits one generic cancel.
local cancels = filter(a_kill_wire, function(b) return b.kind == "tool.cancel" end)
assert_eq(#cancels, 1, "the dying llm aborts its provider request")
assert_eq(cancels[1].id, a_invoke.id, "the cancel names run-A's generated request")

-- Same id in run-C: untouched.
assert_eq(kernel.state_of("run-C", "agent"), "alive", "run-C's agent survives run-A's kill")
assert_eq(kernel.state_of("run-A", "agent"), "dead", "run-A's agent is dead")

-- run-A's correlation dropped with the kill: its late reply resolves nowhere.
assert_true(kernel.bus_response({ id = a_invoke.id, result = { text = "too-late" } }) == nil,
  "a killed actor's late reply is voided")
-- run-C's correlation still resolves.
assert_eq(kernel.bus_response({ id = c_invoke.id, result = { text = "answer-C" } }), "run-C",
  "run-C's correlation still resolves after run-A's kill")
assert_true(kernel.take_run_complete("run-C") ~= nil, "run-C completes")
drain_emitted()
kernel.end_run("run-C", "run_complete")
-- An end_run with no reason is an outright kill (the mag.kill_run path).
-- run-A's only actor was already killed by the modification, so teardown must
-- not emit a duplicate actor_killed event for it.
kernel.end_run("run-A")
local kill_teardown = drain_emitted()
local reasons = {}
for _, e in ipairs(by_kind(kill_teardown, "mag.actor_killed")) do
  reasons[e.run_id] = e.reason
end
assert_eq(reasons["run-C"], "run_complete", "run-C teardown carries its reason")
assert_eq(reasons["run-A"], nil, "kill_run does not re-kill an actor already removed")

-- ==================================================================
-- (f) session-boundary reaping: a new session's begin_run reaps stale
-- contexts from the previous session, and only those
-- ==================================================================

launch("run-E", "s1") -- never terminates: its llm awaits a provider reply
local begun = kernel.begin_run({ run_id = "run-F", run_name = "run-F", session_id = "s2" })
assert_true(begun.ok, "run-F begins under the new session")
assert_eq(#begun.reaped, 1, "one stale run reaped at the session boundary")
assert_eq(begun.reaped[1], "run-E", "the previous session's run is the one reaped")
assert_true(kernel.context("run-E") == nil, "run-E context dropped")
assert_true(kernel.context("run-F") ~= nil, "run-F context live")
local reap_wire = drain_emitted()
-- Reaping uses the same correlation-owned generic cancellation path.
local reap_cancels = filter(reap_wire, function(b) return b.kind == "tool.cancel" end)
assert_eq(#reap_cancels, 1, "the reaped run's llm aborts its provider request")
assert_true(type(reap_cancels[1].id) == "string", "the cancel carries the generated request id")
for _, e in ipairs(by_kind(reap_wire, "mag.actor_killed")) do
  assert_eq(e.run_id, "run-E", "reap kills are stamped with the stale run's id")
  assert_eq(e.reason, "reaped", "session-boundary reap kills carry reason reaped")
end

-- A same-session sibling is NOT reaped: run-G under s2 leaves run-F alone.
local begun_g = kernel.begin_run({ run_id = "run-G", run_name = "run-G", session_id = "s2" })
assert_true(begun_g.ok, "run-G begins")
assert_eq(#begun_g.reaped, 0, "a same-session begin reaps nothing")
assert_true(kernel.context("run-F") ~= nil, "run-F survives its sibling's begin")

-- ==================================================================
-- (g) duplicate live run_id rejects
-- ==================================================================

local dup = kernel.begin_run({ run_id = "run-F", run_name = "run-F", session_id = "s2" })
assert_true(not dup.ok, "a duplicate live run_id rejects")
assert_true(tostring(dup.error):find("already live", 1, true) ~= nil,
  "the rejection names the collision; got " .. tostring(dup.error))

kernel.end_run("run-F")
kernel.end_run("run-G")
drain_emitted()

-- Two independent conversations can receive the same provider call ID. Follow
-- only the published invocation -> firing -> input arrival -> ordered slot.
local pending = {}
for _, run_id in ipairs({ "tool-A", "tool-B" }) do
  local model = the_invoke(launch(run_id, "s2", true), run_id)
  assert_eq(kernel.bus_response { id = model.id, result = {
    tool_calls = { { id = "reused-id", name = "read", args = { path = run_id } } },
  } }, run_id)
  local events = drain_emitted()
  local invoke = the_invoke(events, "tool invocation")
  local slot = assert(invoke.invocation.tool_slot)
  assert_eq(invoke.id, invoke.invocation.capability_id, "bind the public invocation")
  assert_eq(invoke.invocation.actor_id, "executor")
  assert_eq(invoke.invocation.run_id, run_id)
  local firing = assert(filter(events, function(event)
    return event.kind == "mag.firing" and event.run_id == run_id and event.firing_id == slot.firing_id
  end)[1])
  assert_eq(firing.id, "executor")
  local arrival = assert(filter(events, function(event)
    return event.kind == "mag.arrival" and event.run_id == run_id
      and event.arrival_id == firing.arrivals[1].arrival_id
  end)[1])
  local ref = assert(arrival.control_metadata.tool_result_refs[1])
  assert_eq(ref.index, slot.index)
  assert_eq(ref.conversation_id, model.args.conversation_id, "use the provider's actual conversation")
  assert_eq(ref.tool_call_id, "reused-id")
  pending[#pending + 1] = { run_id = run_id, invocation = invoke, firing = firing, ref = ref }
end
assert(pending[1].ref.conversation_id ~= pending[2].ref.conversation_id)
assert(pending[1].invocation.id ~= pending[2].invocation.id)
for index = #pending, 1, -1 do
  local call = pending[index]
  -- Private transport and model IDs are not the open public request ID.
  for _, unrelated in ipairs({ "gate-private", call.ref.tool_call_id }) do
    assert_eq(kernel.bus_response { id = unrelated, invocation = call.invocation.invocation, result = "wrong body" }, nil)
  end
  assert_eq(#by_kind(drain_emitted(), "mag.arrival"), 0, "no settlement from unrelated replies")
  assert_eq(kernel.bus_response { id = call.invocation.id, result = call.run_id }, call.run_id)
  local outputs = filter(drain_emitted(), function(event)
    return event.kind == "mag.arrival" and event.wire == "generic-tool.ToolHandle"
  end)
  assert_eq(#outputs, 1)
  assert_eq(outputs[1].run_id, call.run_id)
  assert_eq(outputs[1].from, call.firing.id)
  assert_eq(outputs[1].control_metadata.firing_id, call.firing.firing_id)
  local observed = outputs[1].value
  assert_eq(observed.kind, "tool_result_status")
  assert_eq(observed.value.results[1].id, call.ref.tool_call_id)
  assert_eq(observed.value.results[1].output, nil, "observer never holds the live body")
  kernel.end_run(call.run_id)
  drain_emitted()
end

local run_id = "partial-on-kill"
local model = the_invoke(launch(run_id, "s2", true), run_id)
assert_eq(kernel.bus_response { id = model.id, result = { tool_calls = {
  { id = "first", name = "read", args = {} }, { id = "second", name = "read", args = {} },
} } }, run_id)
local requests = by_kind(drain_emitted(), "tool.invoke")
assert_eq(#requests, 2)
local first, second = requests[1], requests[2]
assert_eq(first.invocation.tool_slot.index, 1)
assert_eq(kernel.bus_response { id = first.id, result = "summary, not file bytes",
  full_tool_output_path = "/fixture/full-output.txt" }, run_id)
assert_eq(#by_kind(drain_emitted(), "mag.diagnostic"), 0, "one slot does not finalize the batch")
assert(kernel.end_run(run_id))
local terminal = drain_emitted()
local diagnostic = assert(by_kind(terminal, "mag.diagnostic")[1])
assert_eq(diagnostic.from, "executor")
assert_eq(diagnostic.diagnostic.reason, "incomplete_batch_killed")
assert_eq(diagnostic.diagnostic.firing_id, first.invocation.tool_slot.firing_id)
assert_eq(#diagnostic.diagnostic.slots, 1)
local slot = diagnostic.diagnostic.slots[1]
assert_eq(slot.index, 1)
assert_eq(slot.id, "first")
assert_eq(slot.path, "/fixture/full-output.txt")
assert_eq(slot.output, nil)
assert_eq(by_kind(terminal, "tool.cancel")[1].id, second.id)
assert_eq(kernel.bus_response { id = second.id, result = "late" }, nil)

-- Drive the stock preparation adapter with completed executor slots. A second
-- calls edge supplies a different batch to the same model continuation.
local function feedback_graph(mismatch)
  local graph = program(true)
  local llm_actor, executor = graph.actors[1], graph.actors[2]
  local input = { endpoint = { constructor = "ActorEndpoint", value = { id = "feedback" } },
    wire = executor.outputs[1].wire, type = executor.outputs[1].type, type_id = executor.outputs[1].type_id }
  local output = { endpoint = input.endpoint, wire = llm_actor.input.wire,
    type = llm_actor.input.type, type_id = llm_actor.input.type_id }
  graph.actors[3] = { id = "feedback", factory = "tool-result", type_arguments = {}, params = {},
    evidence = { version = 2, identity = "nefor.factory.tool-result", arguments = {},
      input = input.type, output = output.type }, input = input, outputs = { output } }
  graph.nodes[3] = { path = { "feedback" }, members = { "feedback" } }
  graph.routes[2] = { id = "handle", from = executor.outputs[1], to = input, transforms = {} }
  graph.routes[3] = { id = "feedback", from = output, to = llm_actor.input, transforms = {} }
  if mismatch then
    table.remove(graph.routes, 1)
  end
  return graph
end

local files = {}
nefor.fs = {
  sessions_root = function() return "/settlement-test" end,
  mkdir_p = function() return { ok = true } end,
  write_file_new = function(path, text)
    if files[path] ~= nil then return { ok = false } end
    files[path] = text
    return { ok = true }
  end,
}

local function feedback_test(test_run_id, mismatch)
  local graph = feedback_graph(mismatch)
  assert(kernel.begin_run { run_id = test_run_id, session_id = "s2" }.ok)
  local started = kernel.start(test_run_id, graph)
  assert(started.ok, started.error)
  local fb_model = the_invoke(drain_emitted(), test_run_id)
  assert_eq(kernel.bus_response { id = fb_model.id, result = { tool_calls = {
    { id = "same", name = "read", args = {} }, { id = "expected", name = "read", args = {} },
  } } }, test_run_id)
  local fb_requests = by_kind(drain_emitted(), "tool.invoke")
  if mismatch then
    local input = graph.actors[2].input
    local value = { calls = nefor.json.mark_array({
      { id = "same", name = "read", args = {} }, { id = "returned", name = "read", args = {} },
    }) }
    local added = kernel.apply(test_run_id, { types = { [input.type_id] = input.type }, actors = {}, routes = {}, kills = {}, nodes = {}, messages = {
      { to = input, transforms = {}, semantic_type = input.type, semantic_type_id = input.type_id,
        content = { kind = input.wire, value = value, semantic_value = value } },
    } })
    assert(added.ok, added.error)
    fb_requests = by_kind(drain_emitted(), "tool.invoke")
  end
  assert_eq(#fb_requests, 2)
  assert_eq(kernel.bus_response { id = fb_requests[2].id, result = "raw second slot" }, test_run_id)
  assert_eq(#by_kind(drain_emitted(), "mag.diagnostic"), 0)
  if mismatch then
    assert_eq(kernel.bus_response { id = fb_requests[1].id, result = "preview only",
      full_tool_output_path = "producer/full.txt" }, test_run_id)
    local rejected = drain_emitted()
    assert_eq(#by_kind(rejected, "tool.invoke"), 0)
    for _, event in ipairs(by_kind(rejected, "conversation.fact.recorded")) do
      local fact = assert(event.event)
      assert(fact.kind ~= "tool_result_recorded" and fact.kind ~= "tool_error_recorded")
    end
    local unused = filter(by_kind(rejected, "mag.diagnostic"), function(event)
      return event.diagnostic.kind == "unused_tool_results"
    end)
    assert_eq(#unused, 1, "explicit pre-append rejection disposes the fully returned batch")
    assert_eq(unused[1].from, "executor")
    local record = unused[1].diagnostic
    assert_eq(record.firing_id, fb_requests[1].invocation.tool_slot.firing_id)
    assert_eq(record.reason, "feedback_rejected")
    assert_eq(#record.slots, 2)
    assert_eq(record.slots[1].path, "producer/full.txt")
    assert_eq(record.slots[2].index, 2)
    assert_eq(record.slots[2].id, "returned", "disposition refers to the executor slot, not the expected call")
    assert_eq(record.slots[2].path, "/settlement-test/s2/mag/runs/feedback-rejected/tool-results/firing%3a2-2.txt")
    assert_eq(files[record.slots[2].path], "raw second slot")
    assert_eq(record.slots[2].output, nil)
    assert_eq(kernel.bus_response { id = fb_requests[2].id, result = "duplicate" }, nil)
    assert_eq(files[record.slots[2].path], "raw second slot", "late reply cannot replace the file")
  else
    local interrupted = kernel.interrupt_run(test_run_id)
    assert(interrupted ~= nil)
    local continued = drain_emitted()
    local prepared = assert(filter(by_kind(continued, "mag.arrival"), function(event)
      return event.from == "feedback"
    end)[1])
    local refs = prepared.control_metadata.tool_result_refs
    assert_eq(#refs, 2)
    assert_eq(refs[2].index, fb_requests[2].invocation.tool_slot.index)
    assert_eq(refs[2].conversation_id, fb_model.args.conversation_id)
    assert_eq(refs[2].tool_call_id, "expected")
    assert_eq(#by_kind(continued, "mag.diagnostic"), 0, "tool interrupt is not a disposition")
    local continuation = the_invoke(continued, "interrupted tool continuation")
    assert_eq(kernel.bus_response { id = fb_requests[1].id, result = "late tool reply" }, nil)
    assert_eq(kernel.bus_response { id = continuation.id, error = "ambiguous provider failure" }, test_run_id)
    assert_eq(#by_kind(drain_emitted(), "mag.diagnostic"), 0, "failure after append is not a disposition")
    for path in pairs(files) do
      assert(not path:find("feedback-ambiguous/tool-results", 1, true), path)
    end
  end
  kernel.end_run(test_run_id)
  drain_emitted()
end

feedback_test("feedback-rejected", true)
feedback_test("feedback-ambiguous", false)

local function wrapped_terminal()
  local run = "wrapped-terminal"
  local graph = program(true)
  local handle = graph.actors[2].outputs[1]
  local wrapped = { kind = "adt", name = "fixture.WrappedHandle",
    arguments = nefor.json.mark_array({}), constructors = { { name = "Wrapped", payload = handle.type } } }
  graph.result = { from = { type = wrapped, type_id = nefor.semantic_type.id(wrapped),
    leaves = { { port = handle, steps = { { constructor = "Pack",
      value = { owner = wrapped, constructor = "Wrapped", payload = handle.type } } } } }, through = {} } }
  assert(kernel.begin_run { run_id = run, session_id = "s2" }.ok)
  local started = kernel.start(run, graph)
  assert(started.ok, started.error)
  local wt_model = the_invoke(drain_emitted(), run)
  assert_eq(kernel.bus_response { id = wt_model.id, result = {
    tool_calls = { { id = "wrapped-slot", name = "read", args = {} } },
  } }, run)
  local tool = the_invoke(drain_emitted(), run)
  local body = "terminal full body · café\nsecond line"
  assert_eq(kernel.bus_response { id = tool.id, result = body }, run)
  local events = drain_emitted()
  local arrivals = by_kind(events, "mag.arrival")
  local source, terminal_arrival = arrivals[1], arrivals[2]
  local complete = assert(by_kind(events, "mag.run_complete")[1])
  local live = assert(kernel.take_run_complete(run))
  assert_eq(#arrivals, 2)
  assert_eq(source.from, "executor")
  assert_eq(terminal_arrival.from, "mag.result")
  assert(source.observation_seq < terminal_arrival.observation_seq and terminal_arrival.observation_seq < complete.observation_seq)
  assert_eq(live.result.arrival_id, terminal_arrival.arrival_id)
  assert_eq(live.result.semantic_type_id, graph.result.from.type_id)
  assert_eq(live.result.constructor_id, terminal_arrival.constructor_id)
  assert_eq(live.result.value.constructor, "Wrapped")
  assert_eq(live.result.value.value.results[1].output, body)
  assert_eq(complete.output_path, live.output_path)
  local source_path = live.output_path:gsub("@arrival%-%d+%.output$", "@" .. source.arrival_id:gsub(":", "-") .. ".output")
  assert_eq(nefor.json.decode(assert(files[source_path])).value.results[1].output, body)
  assert_eq(nefor.json.decode(assert(files[live.output_path])).value.value.results[1].output, body)
  for _, event in ipairs(events) do
    local encoded = nefor.json.encode(event)
    assert(not encoded:find("terminal full body", 1, true), event.kind .. " echoed the live tool body")
  end
  assert_eq(source.value.kind, "tool_result_status")
  for _, projected in ipairs({ terminal_arrival.value, complete.result }) do
    assert_eq(projected.kind, "tool_result_status")
    assert_eq(projected.value.constructor, "Wrapped")
    assert_eq(projected.value.value.results[1].id, "wrapped-slot")
    assert_eq(projected.value.value.results[1].status, "ok")
  end
  kernel.end_run(run)
  drain_emitted()
end
wrapped_terminal()

-- No status observation is inferred from a matching semantic type or body.
-- Test both a retained opaque sibling and projection back out of an assembly.
do
  local semantic = nefor.semantic_type
  local topo = require("topology").new({ inventory = {}, semantic = semantic, dispatch = function() end, settle_result = function() end })
  local descriptor = program(true).actors[2].outputs[1].type
  local pair = { kind = "product", items = { descriptor, descriptor } }
  local value = { results = { { id = "matching", output = "opaque body" } } }
  local observation = require("result-observation").batch("results", value.results)
  for _, position in ipairs({ 0, 1, 2 }) do
    local assembled
    for slot_index = 0, 1 do
      local arrival = require("typed-value").factory({ arrival_id = "slot:" .. slot_index,
        protocol_wire = "fixture", type = descriptor, type_id = semantic.id(descriptor),
        payload = { value = value }, observation = slot_index == 0 and observation or nil })
      local steps = { { constructor = "Assemble", value = { inputs = pair.items,
        output = pair, slot = slot_index, path = { position }, kind = "product" } } }
      if position < 2 then
        steps[2] = { constructor = "Project", value = { input = pair, output = descriptor, index = position } }
      end
      assembled = topo:transform("result", arrival, steps)
    end
    assert(assembled)
    if position == 0 then
      assert_eq(assembled.observation.value.results[1].id, "matching")
      assert_eq(assembled.observation.value.results[1].output, nil)
    elseif position == 1 then
      assert_eq(assembled.observation, nil)
      assert_eq(assembled.payload.value.results[1].output, "opaque body")
    else
      assert_eq(assembled.observation.value[1].results[1].output, nil)
      assert_eq(assembled.observation.value[2].results[1].output, "opaque body")
    end
  end
end

local persistence = require("libs.output-persistence")
local function persist_slot(root, slot_run_id, output)
  return persistence.persist_tool_slot(root, "s2", slot_run_id, "firing:1", 1, output)
end
local first_path = assert(persist_slot("/settlement-test", "same/run", "one"))
local second_path = assert(persist_slot("/settlement-test", "same-run", "two"))
assert(first_path ~= second_path)
assert_eq(persist_slot("/settlement-test", "same/run", "replacement"), nil)
assert_eq(files[first_path], "one")
assert_eq(files[second_path], "two")
assert_eq(files[assert(persist_slot("relative", "some-run", "written"))], "written")

print("mag-kernel multi_run_test: all cases passed")
