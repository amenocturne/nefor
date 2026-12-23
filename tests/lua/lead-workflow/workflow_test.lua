-- examples/nefor-agent/lead_workflow_test.lua — unit tests for the lead-workflow
-- actor. Driven from
-- `crates/nefor/tests/example_lead_workflow_test.rs`. Mirrors the
-- harness pattern in `example_agentic_workflow_test.rs`.

-- Load Lua files from this checkout; keep the explicit mock preload below.
package.path = _repo_root .. "/lua/?.lua;" .. _repo_root .. "/lua/?/init.lua;"
  .. _repo_root .. "/examples/nefor-agent/?.lua;" .. _repo_root .. "/examples/nefor-agent/?/init.lua;"
  .. _repo_root .. "/plugins/tool-gate/lua/?.lua"
package.searchers = { package.searchers[1], package.searchers[2] }

local workflow_factory = require("libs.lead-workflow")
local json = nefor.json
local lw
local sessions_root = nefor.fs.data_root() .. "/sessions"
local sessions = assert(require("libs.sessions").new({ root = sessions_root }, true))
local agentic_loop
local function new_loop()
  agentic_loop = assert(require("libs.agentic-loop").new {
    current_session_id = sessions.current_id,
    sessions_root = sessions_root,
    provider = "ollama", model = "relay-test",
    login_message = "Sign in to the configured provider before retrying.",
    lead_program = { source_dir = NEFOR_CONFIG_DIR or ".", entry = "mag/lead.mag" },
    resolve_model_snapshot = function()
      local profile = { provider = "ollama", model = "relay-test", compaction_policy = { kind = "Disabled" } }
      return { provider = profile.provider, model = profile.model, compaction_policy = profile.compaction_policy,
        profiles = { current = profile } }
    end,
  })
end
new_loop()
local mag_workspace = require("libs.mag-workspace")
local workspace_store = mag_workspace.new { sessions_root = sessions_root }
local protocol = require("nefor.agentic_loop_protocol")
local function workflow_options(extra)
  local options = {
    tool_gate = "tool-gate",
    sessions_root = sessions_root,
    current_session_id = sessions.current_id,
    resolve_model_snapshot = function() error("test must set a model snapshot") end,
    decide_capability = function(name) return nil, "no tool `" .. name .. "` defines what this capability means" end,
  }
  for key, value in pairs(extra or {}) do options[key] = value end
  return options
end

local function assert_eq(actual, expected, msg)
  if actual ~= expected then
    error(string.format(
      "assertion failed: %s\n  expected: %s\n  actual:   %s",
      msg or "values differ",
      tostring(expected), tostring(actual)), 2)
  end
end

local function assert_true(cond, msg)
  if not cond then error("assertion failed: " .. (msg or "(no message)"), 2) end
end

do
  local opts = workflow_options()
  opts.decide_capability = nil
  local actor, err = workflow_factory.new(opts)
  assert_eq(actor, nil)
  assert_eq(err.code, "invalid_lead_workflow_config")
  assert_true(err.message:find("decide_capability", 1, true))
  opts = workflow_options()
  opts.resolve_model_snapshot = nil
  actor, err = workflow_factory.new(opts)
  assert_eq(actor, nil)
  assert_eq(err.code, "invalid_lead_workflow_config")
  assert_true(err.message:find("resolve_model_snapshot", 1, true))
  for _, value in ipairs({ false, "", 42 }) do
    opts = workflow_options()
    opts.sessions_root = value or nil
    actor, err = workflow_factory.new(opts)
    assert_eq(actor, nil)
    assert_eq(err.code, "invalid_lead_workflow_config")
    assert_true(err.message:find("sessions_root", 1, true))
  end
  local first = assert(workflow_factory.new(workflow_options()))
  local second = assert(workflow_factory.new(workflow_options()))
  assert_true(first._internals.registry ~= second._internals.registry)
  assert_true(first.source ~= second.source)
end

do
  local missing, err = mag_workspace.new {}
  assert_eq(missing, nil)
  assert_eq(err.code, "invalid_mag_workspace_config")
  assert_true(err.message:find("sessions_root", 1, true))
  local first_options = { sessions_root = "/first" }
  local first = mag_workspace.new(first_options)
  first_options.sessions_root = "/second"
  local second = mag_workspace.new(first_options)
  assert_eq(first.lead_workspace("s"), "/first/s/mag/lead", "first workspace holds its root")
  assert_eq(second.lead_workspace("s"), "/second/s/mag/lead", "second workspace has its own root")
end

local cursor = 0
local function drain()
  while true do
    local calls = _test.calls()
    if cursor == #calls then return end
    for i = cursor + 1, #calls do
      local entry = calls[i]
      cursor = i
      if not entry.target then
        local row = { origin = "step", payload = entry.payload }
        agentic_loop.receive_msg(row)
        lw.receive_msg(row)
      end
    end
  end
end

local clear = _test.calls_clear
function _test.calls_clear()
  drain()
  clear()
  cursor = 0
end

local function decode_calls()
  drain()
  local out = {}
  for _, c in ipairs(_test.calls()) do
    local decoded = json.decode(c.payload)
    if type(decoded) == "table" and type(decoded.body) == "table" then
      out[#out + 1] = { body = decoded.body, target = c.target, from = decoded.from }
    end
  end
  return out
end

local function find_call(calls, predicate)
  for _, c in ipairs(calls) do
    if predicate(c) then return c end
  end
  return nil
end

local function find_calls(calls, predicate)
  local out = {}
  for _, c in ipairs(calls) do
    if predicate(c) then out[#out + 1] = c end
  end
  return out
end

local function make_entry(origin, body, from)
  return {
    ts      = "2026-05-08T00:00:00.000Z",
    origin  = origin,
    payload = json.encode({ type = "event", from = from or origin, body = body }),
  }
end

-- Review the declarations MAG has with the stock config (its own structural
-- nodes and the config's), plus the nodes only tests use.
package.path = _repo_root .. "/plugins/mag/lua/mag-kernel/?.lua;" .. package.path
local FACTORY_APPROVALS = {}
for _, path in ipairs({ "/plugins/mag/src/graph/structural-nodes.json",
    "/examples/nefor-agent/nodes/declarations.json", "/plugins/mag/tests/fixtures/test-nodes.json" }) do
  local file = assert(io.open(_repo_root .. path))
  local declarations = json.decode(file:read("*a"))
  file:close()
  local validate = require("node-approval").validate
  for _, declaration in ipairs(declarations) do
    assert(validate(declaration) == nil, declaration.name .. " declares what its nodes mean")
    FACTORY_APPROVALS["nefor.factory." .. declaration.name] = declaration.approval
  end
end

-- A stand-in for the tool gate, for the tool that has a prepare step and a
-- deferred decision. A `mag-apply` invoke is first sent as the gate's prepare
-- request; once lead-workflow answers `tool.prepared`, the invoke follows
-- under the same id, as the gate would send it for a call it lets run.
-- `gate.verdict(prepared)` may return false to refuse instead (the gate then
-- cancels the prepared call).
local gate = { prepared = {}, verdict = nil, answers = {} }

local function gate_settle()
  for id, request in pairs(gate.prepared) do
    local answer = find_call(decode_calls(), function(call)
      return call.body.kind == "tool.prepared" and call.body.id == id
    end)
    local ended = find_call(decode_calls(), function(call)
      return call.body.kind == "tool.result" and call.body.id == id
    end)
    if ended ~= nil then
      gate.prepared[id] = nil
    elseif answer ~= nil then
      gate.prepared[id] = nil
      gate.answers[id] = answer.body
      if gate.verdict == nil or gate.verdict(answer.body) ~= false then
        local invoke = {}
        for key, value in pairs(request) do invoke[key] = value end
        invoke.kind = "lead-workflow.tool.invoke"
        lw.receive_msg(make_entry("tool-gate", invoke))
      else
        lw.receive_msg(make_entry("tool-gate", { kind = "lead-workflow.tool.cancel", id = id }))
      end
    end
  end
end

local function feed(origin, body)
  drain()
  if type(body) == "table" and body.kind == "mag.loaded" and body.factory_approvals == nil then
    body.factory_approvals = FACTORY_APPROVALS
  end
  if type(body) == "table" and body.kind == "lead-workflow.tool.invoke"
      and body.name == "mag-apply" then
    local prepare = {}
    for key, value in pairs(body) do prepare[key] = value end
    prepare.kind = "lead-workflow.tool.prepare"
    gate.prepared[body.id] = prepare
    lw.receive_msg(make_entry(origin, prepare))
  else
    lw.receive_msg(make_entry(origin, body))
    if origin == "example-agent" then agentic_loop.receive_msg(make_entry(origin, body)) end
  end
  gate_settle()
  drain()
end

local selected_model_snapshot
local model_snapshot_resolutions
local settings

-- Start over with other settings. Only before the actor has done anything.
local function configure(extra)
  for key, value in pairs(extra) do settings[key] = value end
  lw = assert(workflow_factory.new(workflow_options(settings)))
end

local function registry() return lw._internals.registry end

-- What a deadline does. Unless a test says otherwise no workflow is quick, and a
-- stop is confirmed in time.
local QUICK_MS, STOP_MS = 3000, 30000
local on_deadline
nefor.process = { after = function(delay_ms, callback) on_deadline(delay_ms, callback) end }

local real_time = os.time
local function at_time(now) os.time = now and function() return now end or real_time end

local function fresh()
  if lw then _test.calls_clear() end
  at_time(nil)
  on_deadline = function(delay_ms, callback) if delay_ms == QUICK_MS then callback() end end
  selected_model_snapshot = { compaction_policy = { kind = "Disabled" }, provider = "snapshot-provider", model = "snapshot-model" }
  model_snapshot_resolutions = 0
  settings = { resolve_model_snapshot = function()
    model_snapshot_resolutions = model_snapshot_resolutions + 1
    return selected_model_snapshot
  end }
  configure {}
  new_loop()
  sessions._internals.reset_state()
  sessions.init()
  _test.set_plugins({ "mag", "tool-gate", "nefor-tui" })
  _test.calls_clear()
end

-- Begins the lead's turn for one request. `answer` ends the turn, after the
-- conversation has recorded everything the turn was sent.
local function lead_turn(request_id)
  local function tell(from, body) agentic_loop.receive_msg(make_entry("step", body, from)) end
  local function sent(kind)
    return assert(find_call(decode_calls(), function(c)
      return c.body.kind == kind and (kind ~= "mag.load" or c.body.entry == "mag/lead.mag")
    end), kind).body
  end
  agentic_loop.submit("lead task", { submission_id = request_id })
  local conversation_id = sent("conversation.active.set").conversation_id
  tell("mag", { kind = "mag.loaded", in_reply_to = sent("mag.load").id, hash = "sha256:lead" })
  local run_id = sent("mag.execute").run_id
  tell("mag", { kind = "mag.run_started", run_id = run_id })
  local begin = sent("mag.host.input").packet.value.value
  assert_eq(sent(protocol.turn_requests.kind).request_ids[1], request_id)
  local announced = false
  for _, row in ipairs(decode_calls()) do
    if row.body.kind == protocol.turn_requests.kind then announced = true end
    if row.body.kind == "mag.host.input" then assert_true(announced, "turn IDs precede host input") end
  end
  _test.calls_clear()
  return { run_id = run_id, answer = function(text)
    local function change(fields)
      fields.turn_id = begin.turn_id
      tell("conversation-manager", { kind = "conversation.projection.delta", conversation_id = conversation_id,
        change = fields })
    end
    local messages = { begin.messages[1] }
    for _, call in ipairs(find_calls(decode_calls(), function(c) return c.body.kind == "mag.host.input" end)) do
      for _, message in ipairs(call.body.packet.value.value.messages or {}) do messages[#messages + 1] = message end
    end
    for _, message in ipairs(messages) do
      change { kind = "message_completed", message = { delivery_id = message.delivery_id.value } }
    end
    change { kind = "turn_completed" }
    tell("mag", { kind = "mag.host.outcome", run_id = run_id, port = "turns", packet = { occurrence = begin.occurrence,
      value = { constructor = "Settled", value = { constructor = "Ok", value = text } } } })
  end }
end

local ANSWERED = { settled = function() return true end, ok = function() end, err = function() end }
local runs_registered = 0

-- A workflow started earlier, whose mag-apply call got a receipt. `by` is the
-- worker that started it, `{ run_id, actor_id, call_id }`; without one, the lead.
local function register_run(options)
  runs_registered = runs_registered + 1
  local by = options.by
  local run = registry():add({
    run_id = options.run_id or "mag-run-registered-" .. runs_registered,
    run_name = options.name or "registered", invocation_label = options.label or "registered.mag",
    caller = by and { principal = "subagent", run_id = by.run_id, actor_id = by.actor_id or "owner.tools",
      call_id = by.call_id, takes_later_result = by.call_id ~= nil } or { principal = "lead" },
    request_ids = options.request_ids or {}, logical_nodes = options.nodes or {},
    call = ANSWERED, stop_calls = {}, has_receipt = true,
  }, options.actors or {})
  drain()
  agentic_loop.receive_msg(make_entry("step", protocol.workflow_started {
    run_id = run.run_id, request_ids = run.request_ids }, "lead-workflow"))
  return run
end

-- The advertised MAG tool points at the injected canonical contract, not at
-- private library source files that the lead cannot read from its workspace.
do
  fresh()
  feed("tool-gate", { kind = "tool-gate.hello" })
  local advertised = find_call(decode_calls(), function(call)
    return call.body.kind == "tool-gate.tools.advertise"
  end)
  assert_true(advertised ~= nil, "lead workflow advertises its tool schemas")
  local write_schema, preview_schema, apply_schema, graph_status_schema
  for _, schema in ipairs(advertised.body.tools or {}) do
    assert_true(type(schema.display) == "table", schema.name .. " has display metadata")
    if schema.name == "mag-write-file" then write_schema = schema end
    if schema.name == "mag-preview" then preview_schema = schema end
    if schema.name == "mag-apply" then apply_schema = schema end
    if schema.name == "mag-status" then graph_status_schema = schema end
  end
  assert_true(write_schema ~= nil, "mag-write-file is advertised")
  assert_true(preview_schema ~= nil, "mag-preview is advertised")
  assert_true(apply_schema ~= nil, "mag-apply is advertised")
  for _, schema in ipairs({ write_schema, preview_schema, apply_schema }) do
    assert_eq(schema.parameters.properties.file.pattern, "^(.*/)?[^/]+\\.(mag|magl)$",
      schema.name .. " advertises a named file with one of the compiler's source suffixes")
  end
  assert_eq(write_schema.parameters.required[1], "file", "write requires file")
  assert_eq(write_schema.parameters.required[2], "new_string", "write requires new_string")
  assert_true(type(write_schema.parameters.properties.old_string) == "table", "write has optional old_string")
  assert_eq(preview_schema.parameters.required[1], "file", "preview requires only file")
  assert_eq(preview_schema.parameters.properties.content, nil, "preview cannot write source")
  assert_true(type(apply_schema.parameters.properties.content) == "table", "apply may create source")
  assert_eq(apply_schema.parameters.properties.run_id, nil, "apply exposes only fresh workflow dispatch")
  assert_true(graph_status_schema ~= nil, "the mag-status schema is advertised")
  assert_true(graph_status_schema.description:find("returns immediately", 1, true) ~= nil
      and graph_status_schema.description:find("doesn't wait for runs", 1, true) ~= nil,
    "mag-status is described as a current-state snapshot, not a wait")
  for _, schema in ipairs(advertised.body.tools or {}) do
    assert_true(schema.name ~= "mag" and schema.name ~= "mag-eval",
      "legacy overloaded MAG tools are not advertised")
  end
end

-- Current authoring dialect. The lead's validators never parse this source —
-- compilation happens in the mag plugin and the validators run over the
-- modification in the mag.loaded reply — so these strings only document what
-- the lead writes to disk.
local READ_ONLY_MAG = [=[
import core.types.{}
import agents.{}
import nefor.actors.{}
import nefor.artifact.{}
import nefor.contracts.{}
import nefor.graph.{}

type WorkerRequest {prompt: String}
let start = nefor.graph.source("worker-task", WorkerRequest {prompt: "Answer the task."})
let worker = agents.agent<WorkerRequest, nefor.contracts.TextAnswer>("worker", agents.AgentConfig {workflow_start: agents.no_workflow_start, model: agents.standard, system: "Answer the task.", toolset: nefor.contracts.Toolset {policy: nefor.contracts.ToolApprovalPolicy.Default, tools: ["read_file"]}})
let out = nefor.graph.output<core.types.Result<nefor.contracts.AgentError, nefor.contracts.TextAnswer>>("worker-output")
nefor.artifact.compile((|graph| => nefor.graph.add_edges(graph, [nefor.graph.edge(start, worker), nefor.graph.edge(worker, out)])): fn(nefor.graph.Graph) -> nefor.graph.Graph)
]=]

local WRITER_MAG = [=[
import core.types.{}
import agents.{}
import nefor.actors.{}
import nefor.artifact.{}
import nefor.contracts.{}
import nefor.graph.{}

type WorkerRequest {prompt: String}
let start = nefor.graph.source("build-task", WorkerRequest {prompt: "Implement feature X."})
let build = agents.agent<WorkerRequest, nefor.contracts.TextAnswer>("build", agents.AgentConfig {workflow_start: agents.no_workflow_start, model: agents.standard, system: "Implement feature X.", toolset: nefor.contracts.Toolset {policy: nefor.contracts.ToolApprovalPolicy.Default, tools: ["read_file", "write_file"]}})
let out = nefor.graph.output<core.types.Result<nefor.contracts.AgentError, nefor.contracts.TextAnswer>>("build-output")
nefor.artifact.compile((|graph| => nefor.graph.add_edges(graph, [nefor.graph.edge(start, build), nefor.graph.edge(build, out)])): fn(nefor.graph.Graph) -> nefor.graph.Graph)
]=]

-- Compact concrete-modification fixtures used inside canonical program envelopes.
-- The agent template namespaces its internals under :id (worker.llm etc.);
-- these are trimmed to the actors the validators care about.
local KERNEL_FACTORIES = { "adapter", "llm", "run-tool", "sink", "stub", "tool-result" }

local function factory_contracts(factories)
  local contracts = {}
  for _, name in ipairs(factories or KERNEL_FACTORIES) do
    contracts[#contracts + 1] = { identity = "nefor.factory." .. name }
  end
  return contracts
end

-- Test fixtures stay compact while still crossing the current artifact
-- boundary: qualified capability factories, top-level routes, endpoint-addressed
-- messages, and a structural result selector.
local function actor_endpoint(id)
  return { constructor = "ActorEndpoint", value = { id = id } }
end

local function actor_port(id, semantic_type, wire)
  return { endpoint = actor_endpoint(id), type = semantic_type or {},
    type_id = type(semantic_type) == "string" and semantic_type or "test-type", wire = wire }
end

local function artifact_from_modification(modification)
  local input_ports, output_ports = {}, {}
  local function endpoint_id(port)
    return port and port.endpoint and port.endpoint.value and port.endpoint.value.id
  end
  for _, route in ipairs(modification.routes or {}) do
    input_ports[endpoint_id(route.to)] = route.to
    local id = endpoint_id(route.from)
    output_ports[id] = output_ports[id] or {}
    output_ports[id][#output_ports[id] + 1] = route.from
  end
  local result_port = modification.result and modification.result.from
  if result_port then
    local id = endpoint_id(result_port)
    output_ports[id] = output_ports[id] or {}
    output_ports[id][#output_ports[id] + 1] = result_port
  end
  local actors = {}
  for _, actor in ipairs(modification.actors or {}) do
    actors[#actors + 1] = {
      id = actor.id, factory = "nefor.factory." .. tostring(actor.factory),
      type_arguments = actor.type_arguments or {},
      params = { ["$mag"] = "packed-value", value = actor.params or {} },
      input = input_ports[actor.id] or actor_port(actor.id, {}, "input"),
      outputs = output_ports[actor.id] or {},
    }
  end
  local messages = {}
  for _, message in ipairs(modification.messages or {}) do
    local to = type(message.to) == "table" and message.to or actor_port(message.to,
      message.semantic_type, type(message.content) == "table" and message.content.kind or "input")
    messages[#messages + 1] = {
      to = to, transforms = message.transforms or {},
      semantic_type = message.semantic_type or to.type,
      semantic_type_id = message.semantic_type_id or to.type_id,
      content = { ["$mag"] = "packed-value", value = message.content },
    }
  end
  local result = modification.result and modification.result.from
  return { types = modification.types or {}, actors = actors,
    routes = modification.routes or {},
    messages = messages, nodes = modification.nodes or {}, kills = modification.kills or {},
    result = result and { from = {
      type = result.type, type_id = result.type_id,
      leaves = { { port = result, steps = {} } }, through = {},
    } } or nil }
end

local function envelope_from_modification(modification)
  return { format = "nefor.mag", version = 4, kind = "program",
    program = { initial = artifact_from_modification(modification), operations = {} } }
end

local function read_only_modification()
  return {
    actors = {
      { id = "worker.entry", factory = "adapter", params = { seed = "provider-in" } },
      { id = "worker.llm", factory = "llm", params = {
        system = "Answer the task.", provider = "chatgpt", model = "gpt-5.6-sol",
        reasoning_effort = "medium", tools = { "read_file" },
      } },
    },
    routes = { { id = "entry/llm",
      from = actor_port("worker.entry", "generic-provider.ProviderOut", "generic-provider.ProviderOut"),
      to = actor_port("worker.llm", "generic-provider.ProviderOut", "generic-provider.ProviderOut"),
      transforms = {},
    } },
    messages = { { to = "worker.entry", content = {
      kind = "nefor.agent.Input", value = { prompt = "<initial task text>" },
    } } },
    kills = {},
    result = { from = actor_port("worker.llm", "generic-provider.TextAnswer", "generic-provider.TextAnswer") },
  }
end

local function writer_modification()
  return {
    actors = { { id = "build.llm", factory = "llm", params = {
      system = "Implement feature X.", provider = "chatgpt", model = "gpt-5.6-luna",
      reasoning_effort = "low", tools = { "read_file", "write_file" },
    } } },
    routes = {},
    messages = { { to = "build.llm", content = { kind = "task", prompt = "<initial task text>" } } },
    kills = {},
    result = { from = actor_port("build.llm", "generic-provider.TextAnswer", "generic-provider.TextAnswer") },
  }
end

local function invocation(session_id, principal, capability_id, actor_id, run_id)
  capability_id = capability_id or "r-provenance/cap-1"
  return {
    session_id = session_id,
    run_id = run_id or "run-provenance",
    run_scope = capability_id:match("^([^/]+)/") or "r-provenance",
    actor_id = actor_id or (principal == "lead" and "lead.run-tool" or "worker.run-tool"),
    capability_id = capability_id,
    principal = principal,
    creator_policy = "Default",
    conversation_id = (actor_id or (principal == "lead" and "lead.run-tool" or "worker.run-tool"))
      .. ":conversation",
  }
end

local function invoke_tool(id, name, args)
  local creator = name == "mag-apply" and invocation(sessions.current_id(), "lead") or nil
  feed("tool-gate", {
    kind = "lead-workflow.tool.invoke",
    id   = id,
    name = name,
    args = args or {},
    invocation = creator,
    caller_id = creator and creator.capability_id,
    from = creator and creator.actor_id,
    approval_policy = "Default",
  })
end

local function tool_result(id)
  return find_call(decode_calls(), function(call)
    return call.body.kind == "tool.result" and call.body.id == id
  end)
end

-- mag-status throttles repeated snapshots of the same target without
-- serializing inspection of distinct concurrent runs or the all-runs view.
do
  fresh()
  at_time(100)

  invoke_tool("status-a-first", "mag-status", { run_id = "A" })
  invoke_tool("status-b", "mag-status", { run_id = "B" })
  invoke_tool("status-a-repeat", "mag-status", { run_id = "A" })

  assert_true(tool_result("status-a-first").body.output ~= nil,
    "first status query for A is allowed")
  assert_true(tool_result("status-b").body.output ~= nil,
    "status query for B is independent of A")
  local repeated = tool_result("status-a-repeat")
  assert_true(repeated.body.error ~= nil,
    "repeated status query for A inside the cooldown is blocked")
  assert_true(string.find(repeated.body.error, "run_id A", 1, true) ~= nil,
    "anti-polling diagnostic identifies the blocked run")
end

do
  fresh()
  at_time(100)

  invoke_tool("status-all-first", "mag-status", {})
  invoke_tool("status-a-after-all", "mag-status", { run_id = "A" })
  assert_true(tool_result("status-all-first").body.output ~= nil,
    "all-runs status query is allowed")
  assert_true(tool_result("status-a-after-all").body.output ~= nil,
    "per-run query is independent of all-runs query")

  fresh()
  at_time(100)
  invoke_tool("status-a-before-all", "mag-status", { run_id = "A" })
  invoke_tool("status-all-after-a", "mag-status", {})
  assert_true(tool_result("status-a-before-all").body.output ~= nil,
    "per-run status query is allowed")
  assert_true(tool_result("status-all-after-a").body.output ~= nil,
    "all-runs query is independent of per-run query")
end

do
  fresh()
  at_time(100)
  invoke_tool("status-expiry-first", "mag-status", { run_id = "expired-run" })
  at_time(159)
  invoke_tool("status-expiry-blocked", "mag-status", { run_id = "expired-run" })
  at_time(160)
  invoke_tool("status-expiry-allowed", "mag-status", { run_id = "expired-run" })
  assert_true(tool_result("status-expiry-blocked").body.error ~= nil,
    "same target remains blocked before 60 seconds")
  assert_true(tool_result("status-expiry-allowed").body.output ~= nil,
    "same target is allowed at cooldown expiry")
end

do
  fresh()
  at_time(100)
  local alpha = register_run { run_id = "mag-run-status-alpha", label = "Inspect alpha" }
  local beta = register_run { run_id = "mag-run-status-beta", label = "Inspect beta" }

  invoke_tool("gate-status-alpha", "mag-status", { run_id = alpha.run_id })
  invoke_tool("gate-status-beta", "mag-status", { run_id = beta.run_id })
  assert_eq(tool_result("gate-status-alpha").body.output.invocation_label, "Inspect alpha",
    "known mag-status returns the registry-owned invocation label")
  assert_eq(tool_result("gate-status-alpha").body.output.run_id, alpha.run_id,
    "first mag-status result retains exact run identity")
  assert_eq(tool_result("gate-status-beta").body.output.invocation_label, "Inspect beta",
    "concurrent mag-status results do not cross-label runs")
  assert_eq(tool_result("gate-status-beta").body.output.run_id, beta.run_id,
    "second mag-status result retains exact run identity")

  _test.calls_clear()
  invoke_tool("gate-status-raw", "mag-status", { run_id = "mag-run-not-known" })
  local unknown = tool_result("gate-status-raw").body.output
  assert_eq(unknown.run_id, "mag-run-not-known",
    "unknown mag-status run ids retain the raw run identity")
  assert_eq(unknown.invocation_label, nil,
    "unknown mag-status run ids cannot acquire a trusted label")
  assert_eq(find_call(decode_calls(), function(call)
    return call.body.kind == "chat.tool.display_primary"
  end), nil, "run-aware labels require no invocation-id display side channel")
end

do
  fresh()
  at_time(100)
  local completed = register_run { run_id = "mag-run-completed-A" }
  registry():close(completed, "completed")

  invoke_tool("status-completed-first", "mag-status", { run_id = completed.run_id })
  invoke_tool("status-completed-repeat", "mag-status", { run_id = completed.run_id })
  assert_eq(tool_result("status-completed-first").body.output.run.status, "completed",
    "completed runs retain normal mag-status semantics")
  assert_true(tool_result("status-completed-repeat").body.error ~= nil,
    "completed run ids use the same target-key cooldown")
end

do
  fresh()
  at_time(100)
  invoke_tool("status-unknown-first", "mag-status", { run_id = "mag-run-missing" })
  invoke_tool("status-unknown-repeat", "mag-status", { run_id = "mag-run-missing" })
  assert_eq(tool_result("status-unknown-first").body.output.status, "run_unknown",
    "an unknown run id is answered with why")
  assert_true(tool_result("status-unknown-repeat").body.error ~= nil,
    "unknown run ids use the same target-key cooldown")
end

local function invoke_tool_with_metadata(id, name, args, metadata)
  feed("tool-gate", {
    kind = "lead-workflow.tool.invoke",
    id = id,
    caller_id = metadata and (metadata.caller_id or (metadata.invocation and metadata.invocation.capability_id)),
    invocation = metadata and metadata.invocation,
    approval_policy = metadata and metadata.invocation and metadata.invocation.creator_policy,
    from = metadata and metadata.invocation and metadata.invocation.actor_id,
    name = name,
    args = args or {},
  })
end

local function write_mag_file(id, file, content)
  invoke_tool(id, "mag-write-file", {
    file = file,
    new_string = content,
  })
  local reply = find_call(decode_calls(), function(c)
    return c.body.kind == "tool.result" and c.body.id == id
  end)
  assert_true(reply ~= nil and reply.body.output and reply.body.output.operation == "created",
    "mag write must create " .. file .. "; got " .. json.encode(_test.calls()))
end

local function execute_mag(id, file)
  invoke_tool(id, "mag-apply", {
    file = file,
  })
end

-- Drive the load handshake and return the load call.
local function feed_loaded(modification, factories)
  local load = find_call(decode_calls(), function(c)
    return c.body.kind == "mag.load" and c.target == "mag"
  end)
  assert_true(load ~= nil,
    "mag compile/apply must emit mag.load to the mag plugin; got "
    .. json.encode(_test.calls()))
  local reply = {
    kind        = "mag.loaded",
    in_reply_to = load.body.id,
    hash        = "sha256:test",
    factories   = factories or KERNEL_FACTORIES,
    factory_contracts = factory_contracts(factories),
    artifact = envelope_from_modification(modification),
  }
  feed("mag", reply)
  return load
end

-- Integration regression for the production mag.loaded boundary: the same
-- factory-shaped reply drives registry capture, preview rendering, default
-- overlay resolution, execute forwarding, and active-run metadata.
do
  fresh()
  local mag_root = _repo_root .. "/mag"
  local context = require("libs.mag-context").new {
    reasoner_intro = "# Reasoner mental model\n\nFixture introduction.",
    guides = {
      { title = "MAG in Five Minutes", path = _mag_checkout .. "/book/01. core/00. MAG in Five Minutes.md" },
      { title = "Nefor MAG in Five Minutes", path = mag_root .. "/book/02. nefor/00. Nefor MAG in Five Minutes.md" },
    },
    book_path = _mag_checkout .. "/book/01. core/README.md",
    module_roots = {
      { name = "mag", path = _mag_checkout .. "/lib" },
      { name = "nefor-mag", path = mag_root .. "/lib" },
      { name = "config", path = _repo_root .. "/examples/nefor-agent/mag/lib" },
    },
    public_modules = { _repo_root .. "/examples/nefor-agent/mag/lib/agents.mag" },
    trailing_sections = { "NESTED TRAILING CONTEXT" },
  }
  configure({
    compose_context = function(base, opts) return context:compose(base, opts) end,
    agent_system = "universal composed prompt",
  })
  write_mag_file("system-overlay-write", "system-overlay.mag", READ_ONLY_MAG)
  _test.calls_clear()
  execute_mag("system-overlay-execute", "system-overlay.mag")
  local modification = read_only_modification()
  modification.actors[2].factory = "structured-output"
  modification.actors[2].params.tools = { "read_file", "mag-preview" }
  local loaded_artifact = artifact_from_modification(modification)
  feed_loaded(modification,
    { "adapter", "structured-output", "run-tool", "sink", "stub", "tool-result" })
  local exec = find_call(decode_calls(), function(c)
    return c.body.kind == "mag.execute" and c.target == "mag"
  end)
  assert_true(exec ~= nil, "configured universal system permits execution")
  assert_eq(loaded_artifact.actors[2].factory,
    "nefor.factory.structured-output", "execute preserves the plugin artifact factory")
  assert_true(type(loaded_artifact.actors[2].type_arguments) == "table",
    "execute preserves the plugin artifact type arguments")
  local patch = exec.body.params_overlay["actor:10:worker.llm"]
  assert_eq(patch.provider, nil, "runtime does not override the authored provider")
  assert_eq(patch.model, nil, "runtime does not override the authored model")
  assert_eq(patch.reasoning_effort, nil,
    "runtime does not override the authored reasoning effort")
  local system = patch.system
  local base_at = assert(system:find("universal composed prompt", 1, true))
  local position_at = assert(system:find("Answer the task.", 1, true))
  local reasoner_at = assert(system:find("# Reasoner mental model", 1, true))
  local core_at = assert(system:find("# MAG in Five Minutes", 1, true))
  local nefor_at = assert(system:find("# Nefor MAG in Five Minutes", 1, true))
  local book_at = assert(system:find("Full MAG Book:", 1, true))
  local inventory_at = assert(system:find("## Public modules", 1, true))
  local trailing_at = assert(system:find("NESTED TRAILING CONTEXT", 1, true))
  assert_true(base_at < position_at and position_at < reasoner_at
      and reasoner_at < core_at and core_at < nefor_at
      and nefor_at < book_at and book_at < inventory_at and inventory_at < trailing_at,
    "nested agents receive authored system first, then reasoner model, both guides, references, inventory, and trailing context")
  local _, reasoner_titles = system:gsub("# Reasoner mental model", "")
  assert_eq(reasoner_titles, 1, "nested reasoner mental model is injected exactly once")
  assert_true(system:find(_mag_checkout .. "/book/01. core/README.md", 1, true) ~= nil,
    "nested agents receive the resolved full-book path")
  assert_true(system:find("### Module `agents` — `", 1, true) ~= nil,
    "nested agents receive the configured public modules")
  local run = registry().open[exec.body.run_id]
  assert_eq(run.nodes["worker.llm"].factory, "nefor.factory.structured-output",
    "run metadata uses the artifact factory identity")
end

-- An agent without MAG tools gets only its authored system and the trailing
-- context; any one MAG tool brings the whole MAG context.
do
  fresh()
  local context = require("libs.mag-context").new {
    reasoner_intro = "# Reasoner mental model\n\nFixture introduction.",
    guides = { { title = "MAG in Five Minutes", path = _mag_checkout .. "/book/01. core/00. MAG in Five Minutes.md" } },
    book_path = _mag_checkout .. "/book/01. core/README.md",
    trailing_sections = { "NESTED TRAILING CONTEXT" },
  }
  configure({
    compose_context = function(base, opts) return context:compose(base, opts) end,
    agent_system = "universal composed prompt",
  })
  write_mag_file("ordinary-write", "ordinary.mag", READ_ONLY_MAG)
  _test.calls_clear()
  execute_mag("ordinary-execute", "ordinary.mag")
  local modification = read_only_modification()
  modification.actors[3] = { id = "status.llm", factory = "llm", params = {
    system = "Report run status.", provider = "chatgpt", model = "gpt-5.6-sol",
    reasoning_effort = "medium", tools = { "read_file", "mag-status" },
  } }
  feed_loaded(modification, { "adapter", "llm", "run-tool", "sink", "stub", "tool-result" })
  local exec = find_call(decode_calls(), function(c)
    return c.body.kind == "mag.execute" and c.target == "mag"
  end)
  assert_true(exec ~= nil, "the workflow is dispatched")
  assert_eq(exec.body.params_overlay["actor:10:worker.llm"].system,
    "universal composed prompt\n\n---\n\nAnswer the task.\n\n---\n\nNESTED TRAILING CONTEXT",
    "an agent with only read_file is not taught MAG")
  local status = exec.body.params_overlay["actor:10:status.llm"].system
  assert_true(status:find("# Reasoner mental model", 1, true) ~= nil
      and status:find("# MAG in Five Minutes", 1, true) ~= nil
      and status:find("# MAG workspace", 1, true) ~= nil,
    "an agent with mag-status is taught MAG")
end

-- Control decoding removes exactly the explicit compiler wrapper;
-- an authored record that resembles a semantic sum stays ordinary user data.
do
  local authored = { type = "sha256:user-authored", value = { nested = true } }
  local artifact = {
    format = "nefor.mag", version = 4, kind = "program", program = {
      initial = {
        types = {},
        actors = { {
          id = "record", factory = "nefor.factory.stub", type_arguments = {},
          params = { ["$mag"] = "packed-value", value = authored },
        } },
        routes = {},
        messages = { {
          to = actor_port("record", {}, "input"), transforms = {},
          semantic_type = {}, semantic_type_id = "test-type",
          content = { ["$mag"] = "packed-value", value = authored },
        } },
        kills = {}, nodes = {}, result = { from = {
          type = {}, type_id = "test-type",
          leaves = { { port = actor_port("record", {}, "result"), steps = {} } }, through = {},
        } },
      },
      operations = {},
    },
  }
  local decoded = assert(mag_workspace.decode_artifact(artifact))
  assert_eq(decoded.modification.actors[1].params.type, "sha256:user-authored",
    "Lua decode preserves a user record shaped like a semantic sum")
  assert_eq(decoded.modification.actors[1].params.value.nested, true,
    "Lua decode never recursively collapses the authored record")
  assert_eq(decoded.modification.messages[1].content.type, "sha256:user-authored",
    "message decoding follows the same one-boundary rule")
  local inventory = mag_workspace.actor_inventory(decoded)
  assert_eq(inventory[1].actor.params.type, "sha256:user-authored",
    "control-plane inventory scans the preserved record without collapsing it")
end

do
  local initial = { types = {}, actors = {}, routes = {}, messages = {}, nodes = {}, kills = {},
    result = { from = { type = {}, type_id = "test-type", leaves = {}, through = {} } } }
  local delta = { types = {}, actors = {}, routes = {}, messages = {}, nodes = {}, kills = {} }
  local _, mixed_program_error = mag_workspace.decode_artifact {
    format = "nefor.mag", version = 4, kind = "program",
    program = { initial = initial, operations = {} }, delta = delta,
  }
  assert_true(mixed_program_error:find("unknown field delta", 1, true) ~= nil,
    "program envelope rejects a delta sibling")
  local _, mixed_delta_error = mag_workspace.decode_artifact {
    format = "nefor.mag", version = 4, kind = "delta", delta = delta,
    program = { initial = initial, operations = {} },
  }
  assert_true(mixed_delta_error:find("unknown field program", 1, true) ~= nil,
    "delta envelope rejects a program sibling")
  local _, delta_operations_error = mag_workspace.decode_artifact {
    format = "nefor.mag", version = 4, kind = "delta",
    delta = { types = {}, actors = {}, routes = {}, messages = {}, nodes = {}, kills = {}, operations = {} },
  }
  assert_true(delta_operations_error:find("unknown field operations", 1, true) ~= nil,
    "delta payload rejects operation residue")
  local _, operation_error = mag_workspace.decode_artifact {
    format = "nefor.mag", version = 4, kind = "program",
    program = { initial = initial, operations = { { extra = true } } },
  }
  assert_true(operation_error:find("unknown field extra", 1, true) ~= nil,
    "program operation rejects unknown fields")
end

-- Template payloads are a sum outside the packed-value boundary. Only Static
-- crosses that boundary; Expression remains an unevaluated reference.
do
  local authored = { constructor = "Expression", value = { ["$mag"] = "packed-value", value = 42 } }
  local function artifact_for(payload)
    return {
      format = "nefor.mag", version = 4, kind = "program", program = {
        initial = { actors = {}, routes = {}, messages = {}, nodes = {}, kills = {}, types = {},
          result = { from = { type = {}, type_id = "test-type", leaves = {}, through = {} } } },
        operations = { {
          id = "expand", on = actor_port("source", {}, "result"),
          captures = {}, expressions = {},
          template = { actors = {}, messages = { {
            to = { endpoint = { constructor = "LocalActorRef", value = { slot = "worker" } }, wire = "input" },
            transforms = {}, content = payload,
          } } },
        } },
      },
    }
  end
  for _, payload in ipairs({
    { constructor = "Static", value = { ["$mag"] = "packed-value", value = authored } },
    { constructor = "Static", value = { ["$mag"] = "packed-value", value = false } },
    { constructor = "Expression", value = "trigger.expression" },
  }) do
    local artifact = artifact_for(payload)
    local before = nefor.json.encode(artifact)
    local decoded = assert(mag_workspace.decode_artifact(artifact))
    local content = decoded.operations[1].template.messages[1].content
    assert_eq(content.constructor, payload.constructor, "template constructor survives decoding")
    if payload.constructor == "Expression" then
      assert_eq(content.value, "trigger.expression", "expression is not unpacked or evaluated")
    elseif payload.value.value == false then
      assert_eq(content.value, false, "false is a valid packed semantic value")
    else
      assert_eq(content.value.constructor, "Expression", "Static user data is not decoded recursively")
      assert_eq(content.value.value["$mag"], "packed-value", "nested user envelope remains user data")
    end
    assert_eq(nefor.json.encode(artifact), before, "decode preserves the immutable artifact")
  end
  for _, payload in ipairs({
    false, "not-a-payload", {}, { constructor = "Unknown", value = "x" },
    { constructor = "Static" }, { constructor = "Expression" },
    { constructor = "Expression", value = 42 },
    { constructor = "Expression", value = "x", extra = true },
    { constructor = "Static", value = authored },
  }) do
    local decoded, err = mag_workspace.decode_artifact(artifact_for(payload))
    assert_eq(decoded, nil, "malformed template payload is rejected")
    assert_true(err:find("program.operations[1].template.messages[1].content", 1, true) ~= nil,
      "template failure includes indexed occurrence context")
  end
  local delta = { format = "nefor.mag", version = 4, kind = "delta", delta = {
    actors = {}, routes = {}, messages = { {
      to = actor_port("worker", {}, "input"), transforms = {},
      semantic_type = {}, semantic_type_id = "test-type",
      content = { ["$mag"] = "packed-value", value = authored },
    } }, nodes = {}, kills = {}, types = {},
  } }
  local decoded = assert(mag_workspace.decode_artifact(delta))
  assert_eq(decoded.modification.messages[1].content.constructor, "Expression",
    "ordinary delta payload stays data, not a template expression")
end

-- Template definitions participate in validation and overlays, but mag-status
-- contains only concrete runtime actors. Each materialization enters through
-- its own lifecycle identity.
do
  fresh()
  configure({ agent_system = "ambient template system" })
  write_mag_file("template-status-write", "template-status.mag", READ_ONLY_MAG)
  _test.calls_clear()
  execute_mag("template-status-execute", "template-status.mag")
  local load = find_call(decode_calls(), function(c)
    return c.body.kind == "mag.load" and c.target == "mag"
  end)
  local artifact = {
    format = "nefor.mag", version = 4, kind = "program", program = {
      initial = {
        types = {},
        actors = { {
          id = "source", factory = "nefor.factory.stub", type_arguments = {},
          params = { ["$mag"] = "packed-value", value = {} },
        } },
        routes = {}, messages = {}, kills = {}, nodes = {},
        result = { from = {
          type = {}, type_id = "test-type",
          leaves = { { port = actor_port("source", {}, "result"), steps = {} } },
          through = {},
        } },
      },
      operations = { {
        id = "expand", on = actor_port("source", {}, "result"),
        captures = {}, expressions = {}, template = {
          actors = { {
            slot = "worker", factory = "nefor.factory.llm", type_arguments = {}, parameter_bindings = {},
            params = { ["$mag"] = "packed-value", value = {
              system = "template authored system", tools = { "read_file" },
            } },
          } },
          messages = {
            { to = { endpoint = { constructor = "LocalActorRef", value = { slot = "worker" } }, wire = "input" },
              content = { constructor = "Expression", value = "worker-input" } },
            { to = { endpoint = { constructor = "LocalActorRef", value = { slot = "worker" } }, wire = "input" },
              content = { constructor = "Static", value = { ["$mag"] = "packed-value", value = {} } } },
          }, kills = {}, nodes = {},
        },
      } },
    },
  }
  feed("mag", {
    kind = "mag.loaded", in_reply_to = load.body.id, hash = "sha256:template-status",
    factories = KERNEL_FACTORIES, factory_contracts = factory_contracts(), artifact = artifact,
  })
  local exec = find_call(decode_calls(), function(c) return c.body.kind == "mag.execute" end)
  assert_true(exec ~= nil, "template program passes definition-time validation")
  assert_true(exec.body.params_overlay["operation:6:expand:template:6:worker"].system
      :find("ambient template system", 1, true) ~= nil,
    "template definitions receive the same agent-system overlay as initial actors")
  local run = registry().open[exec.body.run_id]
  assert_eq(#run.node_order, 1, "template definitions are not registered as runtime nodes")
  assert_eq(run.node_order[1], "source", "initial concrete actor is registered by runtime id")

  feed("mag", { kind = "mag.actor_spawned", run_id = exec.body.run_id,
    id = "expand.worker.0", factory = "nefor.factory.llm" })
  feed("mag", { kind = "mag.actor_spawned", run_id = exec.body.run_id,
    id = "expand.worker.1", factory = "nefor.factory.llm" })
  assert_true(run.nodes["expand.worker.0"] ~= nil and run.nodes["expand.worker.1"] ~= nil,
    "separate materializations become distinct runtime nodes")
  assert_eq(#run.node_order, 3,
    "one definition produces only its concrete materialized instances in bookkeeping")

  at_time(100)
  _test.calls_clear()
  invoke_tool("template-status", "mag-status", { run_id = exec.body.run_id })
  local nodes = tool_result("template-status").body.output.run.nodes
  assert_eq(#nodes, 3, "mag-status excludes the template definition")
  assert_eq(nodes[2].id, "expand.worker.0", "first materialization keeps its runtime identity")
  assert_eq(nodes[3].id, "expand.worker.1", "second materialization keeps its runtime identity")
end


local function latest_mag_load()
  local loads = find_calls(decode_calls(), function(c)
    return c.body.kind == "mag.load" and c.target == "mag"
  end)
  return loads[#loads]
end

local function assert_config_rejected(value, label)
  local actor, err = workflow_factory.new(workflow_options { dependency_module_roots = value })
  assert_eq(actor, nil, label .. " must be rejected")
  assert_eq(err.code, "invalid_lead_workflow_config")
end

do
  fresh()
  write_mag_file("roots-default-write", "roots-default.mag", READ_ONLY_MAG)
  local workspace = workspace_store.lead_workspace(sessions.current_id())
  assert_true(nefor.fs.exists(workspace),
    "the lead's first write creates its writable source directory")
  assert_true(not nefor.fs.exists(workspace .. "/lib"),
    "the workspace does not create a redundant local library directory")
  assert_true(not nefor.fs.exists(workspace .. "/book/README.md"),
    "the MAG Book is not copied into the session")
  _test.calls_clear()
  execute_mag("roots-default-execute", "roots-default.mag")
  local default_load = latest_mag_load()
  assert_true(default_load ~= nil, "default mag execution emits mag.load")
  assert_eq(#default_load.body.module_roots, 1,
    "omitted dependency roots preserve the single workspace root")
  assert_eq(default_load.body.module_roots[1], workspace,
    "the default root is the writable source workspace")

  fresh()
  local configured = { "/deps/standard", "/deps/extra" }
  configure({ dependency_module_roots = configured })
  configured[1] = "/mutated/caller"
  write_mag_file("roots-custom-write", "roots-custom.mag", READ_ONLY_MAG)
  _test.calls_clear()
  execute_mag("roots-custom-execute", "roots-custom.mag")
  local normal_load = latest_mag_load()
  assert_eq(normal_load.body.module_roots[1], "/deps/standard",
    "normal mag defensively copies configured dependency roots")
  assert_eq(normal_load.body.module_roots[2], "/deps/extra",
    "normal mag preserves dependency order")
  assert_true(normal_load.body.module_roots[3]:match("/mag/lead$") ~= nil,
    "normal mag places the caller's workspace source root last")

  -- Mutating an emitted envelope cannot corrupt the roots held for the next
  -- file compilation.
  normal_load.body.module_roots[1] = "/mutated/envelope"
  _test.calls_clear()
  execute_mag("roots-custom-second", "roots-custom.mag")
  local second_load = latest_mag_load()
  assert_eq(second_load.body.module_roots[1], "/deps/standard",
    "later file compiles receive a defensive root copy")

  assert_config_rejected("/not/a/list", "a scalar root configuration")
  assert_config_rejected(false, "a false root configuration")
  assert_config_rejected({ "" }, "an empty root")
  assert_config_rejected({ [1] = "/a", [3] = "/c" }, "a sparse root list")
  assert_config_rejected({ [1] = "/a", [4] = "/d", [5] = "/e" },
    "a root list with multiple holes and trailing numeric keys")
  assert_config_rejected({ [2] = "/b", [3] = "/c" },
    "a root list missing its first index")
  assert_config_rejected({ [1] = "/a", named = "/b" }, "a keyed root list")
end

do
  local invalid_snapshots = {
    { label = "scalar", value = "bad" },
    { label = "empty-provider", value = { provider = "", model = "m" } },
    { label = "empty-model", value = { provider = "p", model = "" } },
    { label = "empty-effort", value = { provider = "p", model = "m", reasoning_effort = "" } },
    { label = "scalar-provider-options", value = {
      provider = "p", model = "m", provider_options = "fast",
    } },
    { label = "array-provider-options", value = {
      provider = "p", model = "m", provider_options = { "fast" },
    } },
    { label = "scalar-profiles", value = { provider = "p", model = "m", profiles = "bad" } },
    { label = "empty-profile-name", value = {
      provider = "p", model = "m", profiles = { [""] = { provider = "p", model = "m" } },
    } },
    { label = "invalid-profile", value = {
      provider = "p", model = "m", profiles = { fast = { provider = "", model = "m" } },
    } },
    { label = "unknown-profile-field", value = {
      provider = "p", model = "m",
      profiles = { fast = { provider = "p", model = "m", extra = true } },
    } },
    { label = "unknown-field", value = { provider = "p", model = "m", extra = true } },
  }
  for _, case in ipairs(invalid_snapshots) do
    fresh()
    if type(case.value) == "table" then
      case.value.compaction_policy = { kind = "Disabled" }
      if type(case.value.profiles) == "table" then
        for _, profile in pairs(case.value.profiles) do
          profile.compaction_policy = { kind = "Disabled" }
        end
      end
    end
    configure({ resolve_model_snapshot = function() return case.value end })
    write_mag_file("invalid-snapshot-write-" .. case.label, "invalid-snapshot.mag", READ_ONLY_MAG)
    _test.calls_clear()
    execute_mag("invalid-snapshot-exec-" .. case.label, "invalid-snapshot.mag")
    feed_loaded(read_only_modification())
    assert_eq(find_call(decode_calls(), function(call)
      return call.body.kind == "mag.execute"
    end), nil, case.label .. " model snapshot fails before mag.execute")
    local rejected = tool_result("invalid-snapshot-exec-" .. case.label)
    assert_true(rejected ~= nil and type(rejected.body.error) == "string"
        and rejected.body.error:find("invalid model snapshot", 1, true) ~= nil,
      case.label .. " model snapshot reports a validation error")
  end
end

do
  fresh()
  local reason = "current model snapshot requires non-empty provider and model"
  configure({ resolve_model_snapshot = function() return nil, reason end })
  write_mag_file("resolver-write", "resolver.mag", READ_ONLY_MAG)
  _test.calls_clear()
  execute_mag("resolver-exec", "resolver.mag")
  feed_loaded(read_only_modification())
  assert_eq(tool_result("resolver-exec").body.error, "mag apply: model snapshot resolver failed: " .. reason)
  assert_eq(find_call(decode_calls(), function(call)
    return call.body.kind == "mag.execute"
  end), nil, "model resolution failure prevents execution")
end

-- Fresh mag apply: the load handshake — mag.load first, internal mag.execute only
-- after the mag.loaded reply validates the modification.

do
  fresh()
  write_mag_file("firing-mag-write-1", "auth-login-map.mag", READ_ONLY_MAG)
  _test.calls_clear()
  execute_mag("firing-mag-execute-1", "auth-login-map.mag")

  -- Synchronous handshake: mag.load is sent first; mag.execute is withheld
  -- until the mag.loaded reply carries the modification.
  local calls = decode_calls()
  local load = find_call(calls, function(c)
    return c.body.kind == "mag.load" and c.target == "mag"
  end)
  assert_true(load ~= nil,
    "fresh mag apply emits mag.load to the plugin; got " .. json.encode(_test.calls()))
  assert_eq(load.body.entry, "auth-login-map.mag", "mag.load names the .mag entry file")
  assert_true(type(load.body.source_dir) == "string" and #load.body.source_dir > 0,
    "mag.load carries the workspace source_dir")

  local premature = find_call(calls, function(c) return c.body.kind == "mag.execute" end)
  assert_eq(premature, nil,
    "mag.execute must NOT be sent before mag.loaded (synchronous handshake)")
  local pre_reply = find_call(calls, function(c)
    return c.body.kind == "tool.result" and c.body.id == "firing-mag-execute-1"
  end)
  assert_eq(pre_reply, nil, "no executing reply until the load handshake resolves")

  selected_model_snapshot = { compaction_policy = { kind = "Disabled" },
    provider = "snapshot-provider-b", model = "snapshot-model-b", reasoning_effort = "high",
    profiles = {
      fast = { compaction_policy = {kind="Disabled"}, provider = "fast-provider", model = "fast-model" },
    },
  }
  _test.calls_clear()
  feed("mag", {
    kind        = "mag.loaded",
    in_reply_to = load.body.id,
    hash        = "sha256:read-only",
    factories   = KERNEL_FACTORIES,
    factory_contracts = factory_contracts(KERNEL_FACTORIES),
    artifact = envelope_from_modification(read_only_modification()),
  })
  calls = decode_calls()

  local exec = find_call(calls, function(c)
    return c.body.kind == "mag.execute" and c.target == "mag"
  end)
  assert_true(exec ~= nil,
    "mag.loaded releases mag.execute; got " .. json.encode(_test.calls()))
  assert_true(type(exec.body.session_id) == "string" and #exec.body.session_id > 0,
    "lead injects session_id on mag.execute")
  assert_eq(exec.body.principal, "subagent",
    "fresh mag apply declares the subagent domain principal")
  assert_eq(exec.body.model_snapshot.provider, "snapshot-provider-b",
    "fresh execution samples the acknowledged provider after loading finishes")
  assert_eq(exec.body.model_snapshot.model, "snapshot-model-b",
    "fresh execution samples the acknowledged model after loading finishes")
  assert_eq(exec.body.model_snapshot.reasoning_effort, "high",
    "fresh execution forwards explicit acknowledged effort")
  assert_eq(exec.body.model_snapshot.profiles.fast.provider, "fast-provider",
    "fresh execution forwards config-resolved model profiles")
  assert_eq(exec.body.model_snapshot.profiles.fast.model, "fast-model",
    "fresh execution preserves the resolved profile model")
  selected_model_snapshot.profiles.fast.provider = "mutated-provider"
  assert_eq(exec.body.model_snapshot.profiles.fast.provider, "fast-provider",
    "fresh execution owns a deep copy of the profile snapshot")
  assert_eq(model_snapshot_resolutions, 1,
    "fresh execution resolves its model snapshot exactly once after validation")

  assert_eq(exec.body.params_overlay, nil,
    "without ambient system context the runtime emits no parameter overlay")
  assert_eq(exec.body.artifact.kind, "program",
    "mag.execute carries the compiled immutable program inline")
  local loaded_artifact = artifact_from_modification(read_only_modification())
  assert_eq(loaded_artifact.actors[2].params.value.provider, "chatgpt",
    "the compiled artifact carries the concrete provider")
  assert_eq(loaded_artifact.actors[2].params.value.model, "gpt-5.6-sol",
    "the compiled artifact carries the concrete model")
  assert_eq(loaded_artifact.actors[2].params.value.reasoning_effort, "medium",
    "the compiled artifact carries the concrete reasoning effort")

  local reply = find_call(calls, function(c)
    return c.body.kind == "tool.result" and c.body.id == "firing-mag-execute-1"
  end)
  assert_true(reply ~= nil and reply.body.output ~= nil, "execute replies executing")
  assert_eq(reply.body.output.status, "executing", "reply reports the program is executing")
  assert_eq(reply.body.output.engine, "mag-kernel", "reply reports the kernel engine")
  assert_eq(reply.body.output.hash, "sha256:read-only", "reply carries the program hash")
  assert_eq(exec.body.run_id, reply.body.output.run_id,
    "mag.execute run_id matches the reply run_id")
  assert_eq(reply.body.output.run_name, "auth-login-map",
    "execute acknowledgment prefers the readable program name")

  -- Active run tracks the structural result actor from artifact metadata.
  local run = registry().open[reply.body.output.run_id]
  assert_true(type(run) == "table", "the started workflow is open")
  _test.calls_clear()
  invoke_tool("firing-mag-status-actors", "mag-status", { run_id = reply.body.output.run_id })
  local status = find_call(decode_calls(), function(c)
    return c.body.kind == "tool.result" and c.body.id == "firing-mag-status-actors"
  end)
  assert_true(status ~= nil, "mag-status returns the active run")
  assert_eq(status.body.output.run.run_name, "auth-login-map",
    "mag-status includes the same readable run name")
  assert_eq(status.body.output.run.terminal, "result", "the intentional result boundary is terminal")
  assert_eq(status.body.output.run.run_id, reply.body.output.run_id,
    "mag-status retains the opaque handle for disambiguation")
  local nodes = status.body.output.run.nodes
  assert_eq(nodes[1].id, "worker.entry", "runtime actor ids are preserved in run summaries")
  assert_eq(nodes[2].reasoner, "nefor.factory.llm",
    "qualified factory identity carried under the reasoner key")
end

do
  fresh()
  write_mag_file("snapshot-runs-write", "snapshot-runs.mag", READ_ONLY_MAG)
  _test.calls_clear()
  execute_mag("snapshot-run-a", "snapshot-runs.mag")
  feed_loaded(read_only_modification())
  local first_exec = find_call(decode_calls(), function(call)
    return call.body.kind == "mag.execute"
  end)
  assert_eq(first_exec.body.model_snapshot.provider, "snapshot-provider")
  assert_eq(first_exec.body.model_snapshot.model, "snapshot-model")
  assert_eq(first_exec.body.model_snapshot.reasoning_effort, nil,
    "absent effort is omitted from the execution snapshot")

  selected_model_snapshot = { compaction_policy = { kind = "Disabled" }, provider = "snapshot-provider-c", model = "snapshot-model-c" }
  _test.calls_clear()
  execute_mag("snapshot-run-c", "snapshot-runs.mag")
  feed_loaded(read_only_modification())
  local second_exec = find_call(decode_calls(), function(call)
    return call.body.kind == "mag.execute"
  end)
  assert_eq(second_exec.body.model_snapshot.provider, "snapshot-provider-c",
    "a later run captures the later acknowledged provider")
  assert_eq(second_exec.body.model_snapshot.model, "snapshot-model-c",
    "a later run captures the later acknowledged model")
  assert_eq(first_exec.body.model_snapshot.provider, "snapshot-provider",
    "later selection cannot retarget an already emitted run snapshot")
end

do
  fresh()
  invoke_tool("firing-bad-path", "mag-write-file", {
    file = "../bad.mag",
    new_string = READ_ONLY_MAG,
  })
  local err = find_call(decode_calls(), function(c)
    return c.body.kind == "tool.result"
       and c.body.id == "firing-bad-path"
       and type(c.body.error) == "string"
  end)
  assert_true(err ~= nil, "invalid MAG path returns a tool.result error")
  assert_true(err.body.error:find("path traversal", 1, true) ~= nil,
    "invalid MAG path error explains path traversal")
end

-- A MAG source file has a name before its extension. Every source tool says
-- so itself, with the value it received, before it writes or compiles anything.
do
  fresh()
  local workspace = workspace_store.lead_workspace(sessions.current_id())
  local unnamed = "which has no name before the extension"
  local cases = {
    { file = ".mag", problem = "must name a file, like `inspect.mag`; got `.mag`, " .. unnamed },
    { file = ".magl", problem = "must name a file, like `inspect.mag`; got `.magl`, " .. unnamed },
    { file = "dir/.mag", problem = "must name a file, like `inspect.mag`; got `dir/.mag`, " .. unnamed },
    { file = "notes.txt", problem = "must name a MAG source file ending in `.mag` or `.magl`, "
        .. "like `inspect.mag`; got `notes.txt`" },
    { file = "mag", problem = "must name a MAG source file ending in `.mag` or `.magl`, "
        .. "like `inspect.mag`; got `mag`" },
  }
  local arguments = {
    ["mag-write-file"] = function(file) return { file = file, new_string = READ_ONLY_MAG } end,
    ["mag-preview"] = function(file) return { file = file } end,
    ["mag-apply"] = function(file) return { file = file, content = READ_ONLY_MAG } end,
  }
  for _, tool_name in ipairs({ "mag-write-file", "mag-preview", "mag-apply" }) do
    for index, case in ipairs(cases) do
      _test.calls_clear()
      local id = "unnamed-" .. tool_name .. "-" .. index
      invoke_tool(id, tool_name, arguments[tool_name](case.file))
      local result = tool_result(id)
      assert_true(result ~= nil, tool_name .. " answers a call for `" .. case.file .. "`")
      assert_eq(result.body.error, tool_name .. ": argument `file` " .. case.problem,
        tool_name .. " states the file-name rule for `" .. case.file .. "`")
      assert_true(find_call(decode_calls(), function(call)
        return call.body.kind == "mag.load" or call.body.kind == "mag.build"
          or call.body.kind == "tool.prepared"
      end) == nil, tool_name .. " neither prepares nor compiles `" .. case.file .. "`")
      local written = io.open(workspace .. "/" .. case.file, "r")
      if written then written:close() end
      assert_true(written == nil, tool_name .. " writes nothing for `" .. case.file .. "`")
    end
  end
  -- The advertised pattern and the worded rule accept the same names.
  local matches = assert(require("nefor.json_schema.pattern").compile(mag_workspace.SOURCE_PATH_PATTERN))
  for _, file in ipairs({ ".mag", ".magl", "dir/.mag", "notes.txt", "mag", "a.mag/", "inspect.mag",
      "checks/inspect.magl", "a.b.mag", "x.mag.txt", "" }) do
    assert_eq(matches(file), mag_workspace.source_name_problem(file) == nil,
      "pattern and rule agree on `" .. file .. "`")
  end
  -- A name with dots before the extension is still a name.
  invoke_tool("named-write", "mag-write-file", { file = "checks/a.b.mag", new_string = READ_ONLY_MAG })
  assert_eq(tool_result("named-write").body.error, nil, "a dotted file name is accepted")
end

-- Workspace-relative paths cannot escape through a symlink component.
do
  fresh()
  local workspace = workspace_store.lead_workspace(sessions.current_id())
  assert(workspace_store.ensure_project(workspace))
  local link = workspace .. "/outside"
  local linked = nefor.fs.symlink("/tmp", link)
  assert_true(linked.ok, "test symlink is created")
  invoke_tool("source-symlink", "mag-write-file", {
    file = "outside/escape.mag", new_string = READ_ONLY_MAG,
  })
  local result = tool_result("source-symlink")
  assert_true(result and result.body.error:find("symlink paths", 1, true) ~= nil,
    "MAG source writes reject symlink escape paths")
end

-- MAG source writes share one strict create/overwrite/exact-edit contract.
do
  fresh()
  invoke_tool("source-create", "mag-write-file", {
    file = "nested/source.mag", new_string = "alpha beta",
  })
  local created = tool_result("source-create").body.output
  assert_eq(created.operation, "created", "first whole-file write creates source")
  invoke_tool("source-overwrite", "mag-write-file", {
    file = "nested/source.mag", new_string = "gamma beta",
  })
  local overwritten = tool_result("source-overwrite").body.output
  assert_eq(overwritten.operation, "overwritten", "later whole-file write overwrites source")
  assert_eq(overwritten.message, "Overwrote the entire file with the provided content.",
    "whole-file overwrite receipt explains the completed action")
  invoke_tool("source-edit", "mag-write-file", {
    file = "nested/source.mag", old_string = " beta", new_string = "",
  })
  local edited = tool_result("source-edit").body.output
  assert_eq(edited.operation, "edited", "old_string selects exact replacement")
  local handle = assert(io.open(edited.source_path, "r"))
  assert_eq(handle:read("*a"), "gamma", "empty new_string deletes the exact match")
  handle:close()
end

-- Inline apply source writes the file before compiling: a failed compile
-- remains editable, and a later call replaces the same file and runs it.
do
  fresh()
  invoke_tool("inline-create", "mag-apply", {
    file = "inline.mag", content = "invalid",
  })
  local load = find_call(decode_calls(), function(c) return c.body.kind == "mag.load" end)
  assert_true(load ~= nil, "inline content creates source and starts compilation")
  feed("mag", { kind = "mag.error", in_reply_to = load.body.id,
    message = "invalid source" })
  local failed = tool_result("inline-create")
  assert_true(failed and failed.body.error:find("invalid source", 1, true) ~= nil,
    "inline apply returns the compiler failure")
  assert_eq(find_call(decode_calls(), function(c)
    return c.body.kind == "mag.execute" or c.body.kind == "mag.apply"
  end), nil, "inline compile failure dispatches no work")
  _test.calls_clear()
  invoke_tool("inline-replace", "mag-apply", {
    file = "inline.mag", content = READ_ONLY_MAG,
  })
  local reload = find_call(decode_calls(), function(c) return c.body.kind == "mag.load" end)
  assert_true(reload ~= nil, "inline content replaces existing source and compiles it")
  assert_eq(tool_result("inline-replace"), nil, "replacement is not an error")
  local workspace = workspace_store.lead_workspace(sessions.current_id())
  local handle = assert(io.open(workspace .. "/inline.mag", "r"))
  assert_eq(handle:read("*a"), READ_ONLY_MAG, "inline content replaced the earlier source")
  handle:close()
end


do
  fresh()
  write_mag_file("firing-mag-write-compile", "deterministic-check.mag", READ_ONLY_MAG)
  _test.calls_clear()
  invoke_tool("firing-mag-compile", "mag-preview", {
    file = "deterministic-check.mag",
  })
  feed_loaded(read_only_modification())

  local calls = decode_calls()
  local reply = find_call(calls, function(c)
    return c.body.kind == "tool.result" and c.body.id == "firing-mag-compile"
  end)
  assert_true(reply ~= nil, "mag compile returns a tool.result")
  local preview = reply.body.output.workflow_tree
  assert_true(type(preview) == "string", "mag preview returns a workflow tree")
  assert_eq(reply.body.output.status, nil, "preview omits redundant status")
  assert_eq(reply.body.output.source_path, nil, "preview omits the known source path")
  local leaked = find_call(calls, function(c)
    return c.body.kind == "mag.execute"
  end)
  assert_eq(leaked, nil, "mag compile previews only and does not send mag.execute")
end

-- A mag.error reply (compile failure) fails the firing with the compiler
-- message instead of leaving it hanging.
do
  fresh()
  write_mag_file("firing-mag-write-badsrc", "broken.mag", "graph nope")
  _test.calls_clear()
  invoke_tool("firing-mag-compile-fail", "mag-preview", {
    file = "broken.mag",
  })
  local load = find_call(decode_calls(), function(c)
    return c.body.kind == "mag.load" and c.target == "mag"
  end)
  assert_true(load ~= nil, "compile emits mag.load")
  _test.calls_clear()
  feed("mag", {
    kind        = "mag.error",
    in_reply_to = load.body.id,
    message     = "graph requires a :terminal binding",
  })
  local err = find_call(decode_calls(), function(c)
    return c.body.kind == "tool.result"
       and c.body.id == "firing-mag-compile-fail"
       and type(c.body.error) == "string"
  end)
  assert_true(err ~= nil, "mag.error resolves the pending compile as a tool error")
  assert_true(err.body.error:find("compilation failed", 1, true) ~= nil
              and err.body.error:find("terminal binding", 1, true) ~= nil,
    "compile failure carries the compiler message; got " .. json.encode(_test.calls()))
end

-- A run_id is rejected even when it names a valid live run. A rejected call
-- neither creates source nor dispatches work; removing the field can recover
-- through the normal one-call source-and-execution path.
for _, run_id in ipairs({ "", "orient", "mag-run-live-apply" }) do
  fresh()
  register_run { run_id = "mag-run-live-apply" }
  _test.calls_clear()
  invoke_tool("apply-with-run-id", "mag-apply", {
    file = "fresh-only.mag", content = READ_ONLY_MAG, run_id = run_id,
  })
  local rejected = tool_result("apply-with-run-id")
  assert_eq(rejected and rejected.body.error,
    "mag-apply: unknown argument `run_id`; accepted arguments: file, content",
    "apply rejects every supplied run_id through its closed schema")
  assert_eq(find_call(decode_calls(), function(c)
    return c.body.kind == "mag.load" or c.body.kind == "mag.build"
      or c.body.kind == "mag.execute" or c.body.kind == "mag.apply"
  end), nil, "unsupported live modification cannot compile or dispatch work")

  invoke_tool("apply-without-run-id", "mag-apply", {
    file = "fresh-only.mag", content = READ_ONLY_MAG,
  })
  feed_loaded(read_only_modification())
  local exec = find_call(decode_calls(), function(c) return c.body.kind == "mag.execute" end)
  assert_true(exec ~= nil, "removing run_id creates source and dispatches in one call")
  assert_true(exec.body.run_id ~= "mag-run-live-apply", "dispatch mints a new run handle")
end

local function has_relayed_lead_turn()
  return find_call(decode_calls(), function(c)
    return c.body.kind == "mag.load" and c.body.entry == "mag/lead.mag"
  end) ~= nil
end

-- File-based MAG application completion grace. Tests drive the deadline
-- callback explicitly (no wall clock).

local function controlled_grace()
  local timers = {}
  on_deadline = function(delay_ms, callback)
    if delay_ms == QUICK_MS then timers[#timers + 1] = callback end
  end
  return timers
end

local function start_file_run(firing_id, file)
  write_mag_file(firing_id .. "-write", file, READ_ONLY_MAG)
  _test.calls_clear()
  execute_mag(firing_id, file)
  feed_loaded(read_only_modification())
  local exec = find_call(decode_calls(), function(c)
    return c.body.kind == "mag.execute" and c.target == "mag"
  end)
  assert_true(exec ~= nil, "file execution reaches the shared run owner")
  return exec.body.run_id
end

do
  fresh()
  local timers = controlled_grace()
  local run_id = start_file_run("grace-fast-success", "grace-fast-success.mag")
  assert_eq(tool_result("grace-fast-success"), nil,
    "execute remains open during the grace window")
  _test.calls_clear()
  feed("mag", { kind = "mag.run_result", run_id = run_id, status = "completed",
    result = { value = "fast result" } })
  local result = tool_result("grace-fast-success")
  assert_eq(result.body.output.status, "completed",
    "completion before grace returns the canonical terminal result")
  assert_eq(result.body.output.result.value, "fast result",
    "sync result preserves canonical payload")
  assert_eq(has_relayed_lead_turn(), false,
    "sync-delivered completion is not relayed as a second lead turn")
  _test.calls_clear()
  timers[1]()
  assert_eq(tool_result("grace-fast-success"), nil, "the deadline of an answered call does nothing")
  assert_eq(has_relayed_lead_turn(), false, "and does not relay a lead turn")
end

do
  fresh()
  controlled_grace()
  local run_id = start_file_run("grace-fast-failure", "grace-fast-failure.mag")
  _test.calls_clear()
  feed("mag", { kind = "mag.run_result", run_id = run_id, status = "failed",
    error = "fast boom" })
  local result = tool_result("grace-fast-failure")
  assert_true(result.body.error:find("fast boom", 1, true) ~= nil,
    "failure before grace returns the canonical terminal failure")
  assert_eq(result.body.status, "failed", "terminal failure keeps failed status")
  assert_eq(result.body.error_code, "run_failed")
  assert_eq(result.body.terminal.status, "failed", "what MAG said is kept whole")
  assert_eq(find_call(decode_calls(), function(c)
    return c.body.kind == "chat.graph_result.append" and c.body.run_id == run_id
  end), nil, "sync mag-apply has no duplicate terminal result projection")
  assert_eq(has_relayed_lead_turn(), false,
    "sync-delivered failure is not relayed a second time")
end

do
  fresh()
  local timers = controlled_grace()
  local run_id = start_file_run("grace-timeout", "grace-timeout.mag")
  _test.calls_clear()
  timers[1]()
  local ack = tool_result("grace-timeout")
  assert_eq(ack.body.output.status, "executing",
    "deadline returns the existing async acknowledgment")
  assert_eq(ack.body.output.run_id, run_id, "acknowledgment preserves the exact run id")
  assert_eq(ack.body.output.engine, "mag-kernel", "acknowledgment preserves the engine")
  assert_eq(ack.body.completion_delivery, "async",
    "grace acknowledgment marks completion for later owner delivery")
  _test.calls_clear()
  feed("mag", { kind = "mag.run_result", run_id = run_id, status = "completed",
    result = { value = "late result" } })
  assert_true(has_relayed_lead_turn(),
    "completion after timeout follows the normal owner-scoped notification path")
  assert_eq(tool_result("grace-timeout"), nil,
    "late completion does not deliver the tool result twice")
end

do
  fresh()
  local timers = controlled_grace()
  local run_id = start_file_run("grace-timeout-file", "grace-timeout-file.mag")
  _test.calls_clear()
  timers[1]()
  local file_ack = tool_result("grace-timeout-file")
  assert_eq(file_ack.body.output.status, "executing",
    "mag-apply identifies the async grace outcome")
  assert_eq(file_ack.body.completion_delivery, "async",
    "mag-apply grace acknowledgment marks async delivery")
  _test.calls_clear()
  feed("mag", { kind = "mag.run_result", run_id = run_id, status = "completed",
    duration_ms = 432000, result = { text = "late file result" } })
  local block = find_call(decode_calls(), function(c)
    return c.body.kind == "chat.graph_result.append" and c.body.run_id == run_id
  end)
  assert_true(block ~= nil, "async mag-apply emits the standard terminal result block")
  assert_eq(block.body.invocation_kind, "apply",
    "terminal result keeps the canonical apply invocation kind")
  assert_eq(block.body.invocation_label, "grace-timeout-file.mag",
    "terminal result keeps the canonical source-file label")
  assert_eq(block.body.duration_ms, 432000,
    "terminal result forwards the runtime-owned duration unchanged")
end

do
  fresh()
  local timers = controlled_grace()
  local first = start_file_run("grace-concurrent-a", "grace-concurrent-a.mag")
  _test.calls_clear()
  local second = start_file_run("grace-concurrent-b", "grace-concurrent-b.mag")
  _test.calls_clear()
  feed("mag", { kind = "mag.run_result", run_id = second, status = "completed",
    result = { value = "second" } })
  assert_eq(tool_result("grace-concurrent-a"), nil,
    "a terminal result cannot settle another run's firing")
  assert_eq(tool_result("grace-concurrent-b").body.output.result.value, "second",
    "terminal correlation is strictly by run_id")
  _test.calls_clear()
  timers[1]()
  assert_eq(tool_result("grace-concurrent-a").body.output.run_id, first,
    "the remaining run keeps its own asynchronous acknowledgment")
end

do
  fresh()
  local timers = controlled_grace()
  local run_id = start_file_run("grace-pre-start-failure", "grace-pre-start-failure.mag")
  _test.calls_clear()
  feed("mag", {
    kind = "mag.error",
    in_reply_to = run_id,
    message = "structured-output actor \"worker.llm\": JsonValue at $.last_output has no faithful OpenAI strict structured-output representation; correction: pass only the success output type",
  })
  local result = tool_result("grace-pre-start-failure")
  assert_true(result ~= nil and type(result.body.error) == "string",
    "pre-start mag.error synchronously fails the invoking tool")
  assert_true(result.body.error:find("worker.llm", 1, true) ~= nil
      and result.body.error:find("$.last_output", 1, true) ~= nil
      and result.body.error:find("pass only the success output type", 1, true) ~= nil,
    "pre-start failure preserves the concrete actionable schema error")
  assert_eq(result.body.output, nil,
    "pre-start failure cannot degrade into an executing acknowledgment")
  assert_eq(result.body.terminal, nil, "a workflow that never started has no result of MAG's")
  assert_eq(registry().open[run_id], nil,
    "pre-start failure leaves no queued active registry entry")
  assert_eq(registry():get(run_id).status, "rejected", "the refused workflow is kept for mag-status")
  assert_eq(find_call(decode_calls(), function(c)
    return c.body.kind == "mag.run_started" and c.body.run_id == run_id
  end), nil, "lead-workflow does not fabricate mag.run_started for a rejected run")
  _test.calls_clear()
  timers[1]()
  assert_eq(tool_result("grace-pre-start-failure"), nil,
    "a stale grace callback cannot emit status=executing after failure")
  invoke_tool("status-after-pre-start-failure", "mag-status", { run_id = run_id })
  local status = tool_result("status-after-pre-start-failure")
  assert_eq(status.body.output.run.status, "rejected",
    "mag-status reports admission rejection, never a queued ghost")
end

-- MAG may refuse a workflow that was asked to stop in the meantime. That ends it
-- too, for the call that started it and the one that stopped it.
do
  fresh()
  controlled_grace()
  local run_id = start_file_run("refused-start", "refused.mag")
  invoke_tool("refused-stop", "mag-terminate", { run_id = run_id })
  _test.calls_clear()
  feed("mag", { kind = "mag.error", in_reply_to = run_id, message = "no such node" })
  assert_eq(tool_result("refused-start").body.error_code, "run_rejected")
  assert_eq(tool_result("refused-stop").body.error, "no such node")
  assert_eq(next(registry().open), nil, "nothing is left waiting")
end

-- Drive the host-side startup handshake, then inspect the actual Begin packet.
local function relayed_lead_prompt()
  local calls = decode_calls()
  local load = find_call(calls, function(c)
    return c.body.kind == "mag.load"
       and c.body.entry == "mag/lead.mag"
  end)
  if load ~= nil then
    agentic_loop.receive_msg(make_entry("mag", {
      kind = "mag.loaded", in_reply_to = load.body.id,
      hash = "sha256:lead",
      artifact = envelope_from_modification(read_only_modification()),
    }))
    calls = decode_calls()
  end
  local exec = find_call(calls, function(c)
    return c.body.kind == "mag.execute" and c.target == "mag"
       and c.body.run_name == "lead"
  end)
  if exec == nil then return nil end
  agentic_loop.receive_msg(make_entry("mag", {
    kind = "mag.run_started", run_id = exec.body.run_id, scope = "lead-scope",
  }))
  local begin = assert(find_call(decode_calls(), function(c)
    return c.target == "mag" and c.body.kind == "mag.host.input"
      and c.body.packet.value.constructor == "Begin"
  end), "relay admits a turn without executing another graph").body
  assert_eq(begin.run_id, exec.body.run_id, "completion uses the live lead run")
  assert_eq(begin.host_binding, exec.body.host_binding, "completion uses the live opening binding")
  local value = begin.packet.value.value
  assert_true(value.turn_id ~= exec.body.run_id, "the relay gets its own turn identity")
  local message = value.messages[1]
  assert_eq(message.authored_prompt.present, false, "completion is not authored human input")
  assert_eq(message.input_cause.value, "internal_async_completion", "completion cause survives host admission")
  return message.content
end

do
  fresh()
  write_mag_file("firing-kernel-write", "kernel-run.mag", READ_ONLY_MAG)
  _test.calls_clear()
  execute_mag("firing-kernel-exec", "kernel-run.mag")
  feed_loaded(read_only_modification())
  local reply = find_call(decode_calls(), function(c)
    return c.body.kind == "tool.result" and c.body.id == "firing-kernel-exec"
  end)
  assert_true(reply ~= nil and reply.body.output ~= nil, "execute replies executing")

  -- Terminal mag.run_result closes the run AND relays a fresh model turn
  -- carrying the sink output content.
  local oversized_output = string.rep("S", 40000)
  _test.calls_clear()
  feed("mag", {
    kind        = "mag.run_result",
    run_id      = reply.body.output.run_id,
    status      = "completed",
    result      = { text = oversized_output },
  })
  assert_eq(registry().open[reply.body.output.run_id], nil,
    "run archived after mag.run_result closes it")

  -- The completion is relayed as a new turn on the hosted lead.
  local prompt = relayed_lead_prompt()
  assert_true(type(prompt) == "string",
    "mag.run_result relays a fresh lead turn; got " .. json.encode(_test.calls()))
  assert_true(prompt:find(string.rep("S", 1000), 1, true) ~= nil,
    "the relayed turn carries the oversized sink output content")
  assert_true(#prompt <= 32768, "the relayed turn fits one model-context item")
  local full_path = prompt:match("Full output: ([^%]]+)%]")
  assert_true(full_path ~= nil, "the truncation marker names the full result file; got " .. prompt:sub(-600))
  local full = assert(io.open(full_path, "rb"))
  assert_eq(full:read("*a"), oversized_output, "the named file holds the whole result")
  full:close()

  -- The visible run-result block is appended to the chat surface. It carries
  -- status + run id, but NOT the output content (that rides the relayed turn
  -- above; no double-render).
  local block = find_call(decode_calls(), function(c)
    return c.body.kind == "chat.graph_result.append" and c.target == "nefor-tui"
  end)
  assert_true(block ~= nil,
    "mag.run_result appends a chat.graph_result block; got " .. json.encode(_test.calls()))
  assert_eq(block.body.run_id, reply.body.output.run_id,
    "result block names the run id")
  assert_eq(block.body.status, "success", "result block status is success")
  assert_eq(block.body.output, nil, "result block must NOT duplicate the relayed output content")
end

-- A successful run can still arrive without usable result content when the
-- sink did not inline a result. Relay that condition explicitly: the lead must
-- not infer findings from success.
do
  fresh()
  write_mag_file("firing-kernel-missing-write", "kernel-missing.mag", READ_ONLY_MAG)
  _test.calls_clear()
  execute_mag("firing-kernel-missing", "kernel-missing.mag")
  feed_loaded(read_only_modification())
  local reply = find_call(decode_calls(), function(c)
    return c.body.kind == "tool.result" and c.body.id == "firing-kernel-missing"
  end)
  assert_true(reply ~= nil and reply.body.output ~= nil, "execute replies executing")

  _test.calls_clear()
  feed("mag", {
    kind        = "mag.run_result",
    run_id      = reply.body.output.run_id,
    status      = "completed",
  })

  local prompt = relayed_lead_prompt()
  assert_true(type(prompt) == "string",
    "missing output still relays a fresh lead turn; got " .. json.encode(_test.calls()))
  assert_true(prompt:find("result content is unavailable", 1, true) ~= nil,
    "the relayed turn names the missing-content condition")
  assert_true(prompt:find("do not infer or fabricate findings", 1, true) ~= nil,
    "the relayed turn forbids fabricating a result from successful status")
  assert_eq(registry().open[reply.body.output.run_id], nil,
    "missing content does not prevent completion")

  local block = find_call(decode_calls(), function(c)
    return c.body.kind == "chat.graph_result.append" and c.target == "nefor-tui"
  end)
  assert_true(block ~= nil, "the visible graph result is appended")
  assert_eq(block.body.status, "success", "missing content does not fail the run")
end

-- The kernel's lifecycle stream drives node statuses (every kernel event
-- carries its run_id — runs are concurrent, the tracker keys by it), and a
-- mag.run_result carrying the sink's result INLINE relays its text.
do
  fresh()
  write_mag_file("firing-kernel-inline-write", "kernel-inline.mag", READ_ONLY_MAG)
  _test.calls_clear()
  execute_mag("firing-kernel-inline", "kernel-inline.mag")
  feed_loaded(read_only_modification())
  local reply = find_call(decode_calls(), function(c)
    return c.body.kind == "tool.result" and c.body.id == "firing-kernel-inline"
  end)
  assert_true(reply ~= nil and reply.body.output ~= nil, "execute replies executing")
  local run_id = reply.body.output.run_id

  -- Kernel lifecycle: every event carries its run_id (concurrent runs track
  -- independently). worker.entry is killed mid-run; the rest complete.
  feed("mag", { kind = "mag.run_started", run_id = run_id, run_name = "kernel-inline" })
  for _, actor in ipairs({
    { id = "worker.entry", factory = "adapter" },
    { id = "worker.llm",   factory = "llm" },
    { id = "sink",         factory = "sink" },
  }) do
    feed("mag", { kind = "mag.actor_spawned", run_id = run_id, id = actor.id, factory = actor.factory })
    feed("mag", { kind = "mag.actor_ready",   run_id = run_id, id = actor.id })
  end
  feed("mag", { kind = "mag.actor_busy", run_id = run_id, id = "worker.entry" })
  feed("mag", { kind = "mag.actor_idle", run_id = run_id, id = "worker.entry" })
  assert_eq(registry().open[run_id].nodes["worker.entry"].status,
    "done", "a settled firing is done while its actor remains resident")
  feed("mag", { kind = "mag.actor_busy", run_id = run_id, id = "worker.entry" })
  assert_eq(registry().open[run_id].nodes["worker.entry"].status,
    "running", "a later firing moves the resident actor back to running")
  feed("mag", { kind = "mag.actor_killed", run_id = run_id, id = "worker.entry" })
  -- An event for a DIFFERENT run must not leak into this one's node table.
  feed("mag", { kind = "mag.actor_killed", run_id = "some-other-run", id = "worker.llm" })
  feed("mag", {
    kind = "mag.run_complete", run_id = run_id, from = "sink",
    result = { text = "INLINE RESULT TEXT" },
  })

  _test.calls_clear()
  feed("mag", {
    kind      = "mag.run_result",
    run_id    = run_id,
    status    = "completed",
    result    = { from = "worker.llm", kind = "generic-provider.TextAnswer",
                  text = "INLINE RESULT TEXT" },
  })

  -- The relayed fresh turn carries the inline result text, without a read diagnostic.
  local prompt = relayed_lead_prompt()
  assert_true(type(prompt) == "string",
    "inline mag.run_result relays a fresh lead turn; got " .. json.encode(_test.calls()))
  assert_true(prompt:find("INLINE RESULT TEXT", 1, true) ~= nil,
    "the relayed turn carries the inline result text; got " .. tostring(prompt))

  -- The result block carries the actors' final statuses, not dispatch-time
  -- pending: killed stays killed, everything else is done.
  local block = find_call(decode_calls(), function(c)
    return c.body.kind == "chat.graph_result.append" and c.target == "nefor-tui"
  end)
  assert_true(block ~= nil, "run-result block appended")
  local statuses = {}
  for _, n in ipairs(block.body.nodes) do statuses[n.id] = n.status end
  assert_eq(statuses["worker.entry"], "killed", "killed actor keeps its terminal state")
  assert_eq(statuses["worker.llm"], "done", "completed actor is done, not pending")
end

-- A failed run appends a failed run-result block carrying the error.
do
  fresh()
  write_mag_file("firing-kernel-fail-write", "kernel-fail.mag", READ_ONLY_MAG)
  _test.calls_clear()
  execute_mag("firing-kernel-fail", "kernel-fail.mag")
  feed_loaded(read_only_modification())
  local reply = find_call(decode_calls(), function(c)
    return c.body.kind == "tool.result" and c.body.id == "firing-kernel-fail"
  end)
  assert_true(reply ~= nil and reply.body.output ~= nil, "execute replies executing")

  _test.calls_clear()
  feed("mag", {
    kind   = "mag.run_result",
    run_id = reply.body.output.run_id,
    status = "failed",
    error  = "kernel boom",
  })
  local block = find_call(decode_calls(), function(c)
    return c.body.kind == "chat.graph_result.append" and c.target == "nefor-tui"
  end)
  assert_true(block ~= nil,
    "failed mag.run_result appends a chat.graph_result block; got " .. json.encode(_test.calls()))
  assert_eq(block.body.status, "failed", "result block status is failed")
  assert_true(type(block.body.error) == "string"
              and block.body.error:find("kernel boom", 1, true) ~= nil,
    "failed result block carries the error")
end


-- Structural result metadata is required even though result collection is not
-- represented as an actor.
do
  fresh()
  write_mag_file("firing-sink-missing-write", "no-sink.mag", READ_ONLY_MAG)
  _test.calls_clear()
  execute_mag("firing-sink-missing", "no-sink.mag")
  local m = read_only_modification()
  m.result = nil
  feed_loaded(m)
  local calls = decode_calls()
  assert_eq(find_call(calls, function(c) return c.body.kind == "mag.execute" end), nil,
    "missing result boundary blocks mag.execute")
  local err = find_call(calls, function(c)
    return c.body.kind == "tool.result"
       and c.body.id == "firing-sink-missing"
       and type(c.body.error) == "string"
  end)
  assert_true(err ~= nil
              and err.body.error:find("requires result", 1, true) ~= nil,
    "missing result boundary is rejected; got " .. json.encode(_test.calls()))
end

do
  fresh()
  write_mag_file("firing-sink-orphan-write", "orphan-sink.mag", READ_ONLY_MAG)
  _test.calls_clear()
  execute_mag("firing-sink-orphan", "orphan-sink.mag")
  local m = read_only_modification()
  m.result = nil
  feed_loaded(m)
  local err = find_call(decode_calls(), function(c)
    return c.body.kind == "tool.result"
       and c.body.id == "firing-sink-orphan"
       and type(c.body.error) == "string"
  end)
  assert_true(err ~= nil
              and err.body.error:find("requires result", 1, true) ~= nil,
    "an orphaned result fixture is rejected; got " .. json.encode(_test.calls()))
end

-- A writer program already admitted by the tool gate reaches MAG without a second approval.
do
  fresh()
  write_mag_file("firing-writer-write", "feature-build.mag", WRITER_MAG)
  _test.calls_clear()
  execute_mag("firing-writer", "feature-build.mag")
  feed_loaded(writer_modification())
  local calls = decode_calls()
  local exec = find_call(calls, function(c)
    return c.body.kind == "mag.execute" and c.target == "mag"
  end)
  assert_true(exec ~= nil,
    "admitted write-capable MAG apply must reach the kernel; got "
    .. json.encode(_test.calls()))
  assert_eq(exec.body.params_overlay, nil,
    "writer needs no runtime overlay without ambient system context")
  assert_eq(artifact_from_modification(writer_modification()).actors[1].params.value.reasoning_effort, "low",
    "writer keeps the effort authored in the compiled artifact")
end

-- TUI-requested workflow termination settles and renders every run without
-- turning the user's stop decision into replacement lead work.
do
  fresh()
  local run_ids = {}
  for i = 1, 2 do
    run_ids[i] = register_run { actors = { { id = "worker-" .. i, factory = "llm" } }, name = "terminated-" .. i }.run_id
  end
  _test.calls_clear()
  feed("nefor-tui", { kind = "chat.workflows.terminate_requested", scope = "all" })
  assert_eq(registry().open[run_ids[1]].stopped_for,
    "user-tui-termination", "TUI provenance classifies the first live run")
  assert_eq(registry().open[run_ids[2]].stopped_for,
    "user-tui-termination", "TUI provenance classifies every live run")

  local stopped = {}
  for _, call in ipairs(decode_calls()) do
    assert_true(call.body.kind ~= "mag.kill_all_runs", "bulk stop must not kill the lead host")
    if call.target == "mag" and call.body.kind == "mag.kill_run" then
      stopped[#stopped + 1] = call.body.run_id
    end
  end
  assert_eq(#stopped, #run_ids, "owner terminates exactly its own runs")
  for i in ipairs(run_ids) do
    assert_eq(stopped[i], run_ids[i])
  end

  for i, run_id in ipairs(run_ids) do
    feed("mag", { kind = "mag.run_result", run_id = run_id,
      status = "killed", error = "run killed" })
    local calls = decode_calls()
    assert_true(find_call(calls, function(c)
      return c.body.kind == "chat.graph_result.append"
        and c.body.run_id == run_id
        and c.body.status == "failed"
        and c.body.error == "run killed"
    end) ~= nil, "user-terminated run " .. i .. " remains visibly failed")
    assert_eq(registry():get(run_id).status, "failed")
  end
  assert_eq(find_call(decode_calls(), function(c) return c.body.kind == "mag.execute" end), nil,
    "multiple killed workflows create no replacement lead turn")

  _test.calls_clear()
  for _, run_id in ipairs(run_ids) do
    feed("mag", { kind = "mag.run_result", run_id = run_id,
      status = "killed", error = "duplicate" })
  end
  assert_eq(#decode_calls(), 0, "duplicate user-termination terminals remain idempotent")
end

-- File-based apply cancellation invalidates by dispatch firing, is idempotent,
-- and makes either kind of late compiler response a silent no-op.
do
  fresh()
  write_mag_file("file-pending-write", "pending-cancel.mag", READ_ONLY_MAG)
  _test.calls_clear()
  execute_mag("file-pending-execute", "pending-cancel.mag")
  local load = latest_mag_load()
  assert_true(load ~= nil, "the file is compiled before cancellation")

  _test.calls_clear()
  feed("tool-gate", { kind = "lead-workflow.tool.cancel", id = "file-pending-execute" })
  local cancel_calls = decode_calls()
  assert_eq(find_call(cancel_calls, function(c) return c.body.kind == "tool.result" end), nil,
    "canceling an unsubmitted file load emits no source settlement")

  feed("tool-gate", { kind = "lead-workflow.tool.cancel", id = "file-pending-execute" })
  feed("mag", { kind = "mag.loaded", in_reply_to = load.body.id, hash = "sha256:file-late",
    factory_contracts = factory_contracts(),
    artifact = envelope_from_modification(read_only_modification()) })
  feed("mag", { kind = "mag.error", in_reply_to = load.body.id,
    message = "late compiler failure" })
  local calls = decode_calls()
  assert_eq(find_call(calls, function(c) return c.body.kind == "mag.execute" end), nil,
    "duplicate cancel and late loaded response cannot execute file work")
  assert_eq(find_call(calls, function(c) return c.body.kind == "tool.result" end), nil,
    "late loaded/error responses cannot settle canceled file execute again")
  assert_eq(next(registry().open), nil,
    "late file responses register no active run")
end

-- A workflow's name is the file path with "/" as "-", cut to
-- 20 bytes without splitting a character.
do
  for i, case in ipairs({
    { "a/b/c.mag", "a-b-c" },
    { "nested/deep/graph-name.mag", "nested-deep-graph-na" },
    { "плагины/граф.mag", "плагины-гр" },
  }) do
    fresh()
    write_mag_file("name-write-" .. i, case[1], READ_ONLY_MAG)
    _test.calls_clear()
    execute_mag("name-execute-" .. i, case[1])
    local load = latest_mag_load()
    assert_true(load ~= nil, "the load for " .. case[1] .. " is pending")
    feed_loaded(read_only_modification())
    local exec = find_call(decode_calls(), function(c) return c.body.kind == "mag.execute" end)
    assert_eq(exec.body.run_name, case[2], "run name for " .. case[1])
  end
end

-- Non-root run control is direct-dispatch authority, not graph ancestry. The
-- same actor may inspect or terminate its detached run; every other actor,
-- including the owning run and descendants, receives the same denial.
do
  fresh()
  local direct_actor = "parent.run-tool"
  local sibling_actor = "sibling.run-tool"
  local child_actor = "child.run-tool"
  local direct_id = register_run { by = { run_id = "parent-run", actor_id = direct_actor } }.run_id
  local sibling_id = register_run { by = { run_id = "sibling-run", actor_id = sibling_actor } }.run_id
  local grandchild_id = register_run { by = { run_id = "child-run", actor_id = child_actor } }.run_id

  local function metadata_for(actor, owning_run)
    return { invocation = invocation(sessions.current_id(), "subagent",
      "scope/cap-" .. actor:gsub("[^%w]", "-"), actor, owning_run) }
  end
  local direct = metadata_for(direct_actor, "parent-run")
  local sibling = metadata_for(sibling_actor, "sibling-run")

  _test.calls_clear()
  invoke_tool_with_metadata("direct-status", "mag-status", { run_id = direct_id }, direct)
  local reply = find_call(decode_calls(), function(c) return c.body.id == "direct-status" end)
  assert_true(reply ~= nil and reply.body.output.run.run_id == direct_id,
    "subagent may status a detached run it directly dispatched")

  invoke_tool_with_metadata("direct-kill", "mag-terminate", { run_id = direct_id }, direct)
  assert_true(find_call(decode_calls(), function(c)
    return c.body.kind == "mag.kill_run" and c.body.run_id == direct_id
  end) ~= nil, "subagent may terminate a detached run it directly dispatched")

  local denied = {
    { label = "self", actor = direct_actor, target = direct_id },
    { label = "ancestor", actor = direct_actor, target = "mag-run-ancestor" },
    { label = "sibling", actor = direct_actor, target = sibling_id },
    { label = "grandchild", actor = direct_actor, target = grandchild_id },
    { label = "tool", actor = direct_actor, target = "mag-run-attached-tool" },
    { label = "descendant", actor = child_actor, target = direct_id },
  }
  for _, case in ipairs(denied) do
    local md = metadata_for(case.actor, case.target)
    for _, tool in ipairs({ "mag-status", "mag-terminate" }) do
      _test.calls_clear()
      invoke_tool_with_metadata(case.label .. "-" .. tool, tool,
        { run_id = case.target }, md)
      local result = find_call(decode_calls(), function(c)
        return c.body.kind == "tool.result" and c.body.id == case.label .. "-" .. tool
      end)
      assert_true(result ~= nil, case.label .. " " .. tool .. " fails immediately")
      local code = result.body.error_code
        or (result.body.output and (result.body.output.error_code or result.body.output.status))
      assert_true(code == "run_control_unauthorized" or code == "run_control_self"
          or code == "run_unknown",
        case.label .. " " .. tool .. " has a stable structured denial")
    end
  end

  _test.calls_clear()
  invoke_tool_with_metadata("direct-list", "mag-status", {}, direct)
  reply = find_call(decode_calls(), function(c) return c.body.id == "direct-list" end)
  assert_eq(#reply.body.output.active, 1, "unscoped subagent status lists only direct runs")
  assert_eq(reply.body.output.active[1].run_id, direct_id,
    "unscoped filtering excludes sibling and grandchild runs")

  -- A worker of the same name in another workflow made from the same program is
  -- another worker: it neither sees nor stops this one's, and may ask when it did.
  _test.calls_clear()
  local namesake = metadata_for(direct_actor, "parent-run-again")
  invoke_tool_with_metadata("namesake-list", "mag-status", {}, namesake)
  assert_eq(#tool_result("namesake-list").body.output.active, 0)
  local other_id = register_run { by = { run_id = "parent-run", actor_id = direct_actor } }.run_id
  invoke_tool_with_metadata("namesake-kill", "mag-terminate", { run_id = other_id }, namesake)
  assert_eq(tool_result("namesake-kill").body.output.status, "run_control_unauthorized")
  assert_eq(registry():get(other_id).stopped_for, nil)

  -- Model-supplied caller_id cannot forge the kernel-stamped actor identity.
  _test.calls_clear()
  feed("tool-gate", { kind = "lead-workflow.tool.invoke", id = "forged", name = "mag-status",
    caller_id = direct_actor, invocation = sibling.invocation, args = { run_id = direct_id } })
  reply = find_call(decode_calls(), function(c) return c.body.id == "forged" end)
  assert_eq(reply.body.output.error_code, "run_control_unauthorized",
    "forged caller metadata is ignored in favor of stamped invocation provenance")
end

-- Workers have the same fresh-dispatch-only tool contract as the lead,
-- including when they supply a handle for their own directly dispatched child.
do
  fresh()
  local actor = "parent.run-tool"
  local child_id = register_run { by = { run_id = "mag-run-parent", actor_id = actor } }.run_id
  local metadata = { invocation = invocation(sessions.current_id(), "subagent",
    "scope/cap-parent-apply", actor, "mag-run-parent") }
  _test.calls_clear()
  invoke_tool_with_metadata("apply-child", "mag-apply", {
    file = "authority-delta.mag", content = "(artifact nil)", run_id = child_id,
  }, metadata)
  local result = tool_result("apply-child")
  assert_eq(result and result.body.error,
    "mag-apply: unknown argument `run_id`; accepted arguments: file, content",
    "workers cannot modify even their own dispatched live run")
  assert_eq(find_call(decode_calls(), function(c)
    return c.body.kind == "mag.load" or c.body.kind == "mag.build"
      or c.body.kind == "mag.execute" or c.body.kind == "mag.apply"
  end), nil, "worker live modification is rejected before compilation or dispatch")
end

-- double-Esc interrupts DETACHED dispatched runs (the tag-blocking incident)
--
-- A fresh `mag apply` is FIRE-AND-FORGET: it acks "executing" at dispatch
-- and the lead's turn completes and goes idle while the sub-run churns. When
-- the user double-Escs, the agentic-loop's own interrupt sees NOTHING (the lead
-- is not blocked on a current_run_id), so the detached runs would sail on — the
-- verified incident. lead-workflow owns state.active_runs, so its own
-- `chat.interrupt_all` subscription interrupts EACH detached run. This is the
-- end-to-end test whose absence let the bug ship.
do
  fresh()
  -- Dispatch two detached runs through the real load/execute handshake. Clear
  -- the call log between them so feed_loaded matches each run's own mag.load
  -- (both are on the bus otherwise, and the matcher takes the first).
  write_mag_file("firing-a", "run-a.mag", READ_ONLY_MAG)
  execute_mag("firing-exec-a", "run-a.mag")
  feed_loaded(read_only_modification())
  _test.calls_clear()
  write_mag_file("firing-b", "run-b.mag", READ_ONLY_MAG)
  execute_mag("firing-exec-b", "run-b.mag")
  feed_loaded(read_only_modification())

  local run_ids = {}
  for id, _ in pairs(registry().open) do run_ids[#run_ids + 1] = id end
  assert_eq(#run_ids, 2, "two detached dispatched runs are tracked in active_runs")
  _test.calls_clear()

  -- The TUI can broadcast chat.interrupt_all on exit even with no active lead turn.
  feed("nefor-tui", { kind = "chat.interrupt_all" })

  local interrupts = find_calls(decode_calls(), function(c)
    return c.body.kind == "mag.interrupt_run" and c.target == "mag"
  end)
  assert_eq(#interrupts, 2,
    "interrupt_all interrupts EVERY detached run; got " .. json.encode(_test.calls()))
  local hit = {}
  for _, c in ipairs(interrupts) do
    hit[c.body.run_id] = true
    -- A dispatched run is ephemeral: it must be TERMINATED (ended failed), not
    -- gracefully interrupted — otherwise its agent llm re-fires and answers
    -- "Completed", relaying a phantom success (the incident this fixes).
    assert_true(c.body.terminate == true,
      "detached run " .. tostring(c.body.run_id) .. " is TERMINATED, not gracefully interrupted")
  end
  for _, rid in ipairs(run_ids) do
    assert_true(hit[rid], "detached run " .. rid .. " was interrupted by double-Esc")
  end
end

-- (relay of interruption) An interrupted dispatched run settles failed
-- "interrupted by user"; that failure must reach the lead's next turn through
-- the relay — never a silent disappearance (the no-amnesia principle). Spies
-- the relay to prove the failure crosses the layer boundary intact.
do
  fresh()
  write_mag_file("firing-relay", "relay.mag", READ_ONLY_MAG)
  execute_mag("firing-exec-relay", "relay.mag")
  feed_loaded(read_only_modification())
  local run_id = next(registry().open)
  assert_true(type(run_id) == "string", "a run is tracked after dispatch")

  _test.calls_clear()

  feed("mag", {
    kind = "mag.run_result", run_id = run_id,
    status = "failed", error = "interrupted by user",
  })
  local captured = assert(find_call(decode_calls(), function(c)
    return c.body.kind == protocol.workflow_ended.kind and c.body.run_id == run_id
  end)).body
  assert_true(captured.for_lead,
    "the interrupted run's failure reaches agentic-loop's relay")
  assert_eq(captured.status, "failed", "relay carries the failed status")
  assert_true(type(captured.error) == "string"
    and captured.error:find("interrupted by user") ~= nil,
    "relay carries the interruption reason — not a silent drop")
  assert_eq(next(registry().open), nil,
    "the interrupted run is closed out of active_runs")
end

-- (fresh mag apply dispatch cancel propagation) A `tool.cancel` addressed to a
-- fresh `mag apply` DISPATCH firing propagates into that detached run —
-- completeness for the general cancel route.
do
  fresh()
  controlled_grace()
  local run_id = start_file_run("firing-exec-c", "run-c.mag")
  _test.calls_clear()

  feed("tool-gate", { kind = "lead-workflow.tool.cancel", id = "firing-exec-c" })
  local interrupt = find_call(decode_calls(), function(c)
    return c.body.kind == "mag.interrupt_run" and c.target == "mag"
       and c.body.run_id == run_id
  end)
  assert_true(interrupt ~= nil,
    "a cancel for the dispatch firing interrupts the detached run")
  assert_true(interrupt.body.terminate == true,
    "the dispatch-firing cancel TERMINATES the detached run (ends it failed)")

  _test.calls_clear()
  feed("tool-gate", { kind = "lead-workflow.tool.cancel", id = "firing-nope" })
  assert_eq(find_call(decode_calls(), function(c)
    return c.body.kind == "mag.interrupt_run"
  end), nil, "a cancel for an unknown firing emits no interrupt")
end

-- (interrupt_all with nothing dispatched is a clean no-op)
do
  fresh()
  _test.calls_clear()
  feed("nefor-tui", { kind = "chat.interrupt_all" })
  assert_eq(find_call(decode_calls(), function(c)
    return c.body.kind == "mag.interrupt_run"
  end), nil, "no active runs → interrupt_all emits nothing")
end

-- Delayed gate approvals consume their preserved invocation provenance. Lead
-- provenance still receives the stable detached acknowledgement; if approval
-- lands after a session switch, MAG fails before touching a workspace or
-- starting a compiler load.
do
  fresh()
  local owning_session = sessions.current_id()
  write_mag_file("provenance-write", "provenance.mag", READ_ONLY_MAG)
  _test.calls_clear()
  invoke_tool_with_metadata("provenance-mag-lead", "mag-apply", {
    file = "provenance.mag",
  }, { invocation = invocation(owning_session, "lead") })
  feed_loaded(read_only_modification())
  local lead_exec = find_call(decode_calls(), function(c) return c.body.kind == "mag.execute" end)
  assert_eq(lead_exec.body.parent_run_id, "run-provenance", "a lead child names its creator run")
  local lead_ack = find_call(decode_calls(), function(c)
    return c.body.kind == "tool.result" and c.body.id == "provenance-mag-lead"
  end)
  assert_true(lead_ack ~= nil and lead_ack.body.output.status == "executing",
    "lead provenance yields the immediate stable mag acknowledgement")
  assert_true(registry().open[lead_ack.body.output.run_id] ~= nil,
    "lead provenance preserves the background acknowledgement")

  fresh()
  owning_session = sessions.current_id()
  register_run { run_id = "mag-run-provenance", actors = { { id = "worker.run-tool", factory = "nefor.factory.run-tool" } } }
  _test.calls_clear()
  invoke_tool_with_metadata("provenance-mag-agent", "mag-apply", {
    file = "provenance-attached.mag", content = READ_ONLY_MAG,
  }, { caller_id = "r-agent/cap-1", invocation = invocation(owning_session, "subagent",
    "r-agent/cap-1", nil, "mag-run-provenance") })
  feed_loaded(read_only_modification())
  local detached_exec = find_call(decode_calls(), function(c) return c.body.kind == "mag.execute" end)
  assert_true(detached_exec ~= nil and registry().open[detached_exec.body.run_id] ~= nil,
    "subagent file mag is detached and registered under its direct dispatcher")
  assert_eq(detached_exec.body.parent_run_id, "mag-run-provenance",
    "a detached child still names its creator run")
  assert_eq(registry():get(detached_exec.body.run_id).caller.actor_id,
    "worker.run-tool", "kernel-stamped actor owns the detached file run")
  assert_true(find_call(decode_calls(), function(c)
    return c.body.kind == "tool.result" and c.body.id == "provenance-mag-agent"
  end) ~= nil, "detached file mag acknowledges its stable run handle immediately")
  _test.calls_clear()
  feed("mag", { kind = "mag.run_result", run_id = detached_exec.body.run_id,
    status = "completed", result = { text = "detached result" } })

  fresh()
  owning_session = sessions.current_id()
  local stale_mag = invocation(owning_session, "lead", "r-stale/cap-1")
  dofile(_repo_root .. "/tests/lua/sessions/finish.lua")(sessions)
  fresh()
  _test.calls_clear()
  invoke_tool_with_metadata("stale-mag", "mag-apply", {
    file = "never-loaded.mag",
  }, { invocation = stale_mag })
  local calls = decode_calls()
  local stale_error = find_call(calls, function(c)
    return c.body.kind == "tool.result" and c.body.id == "stale-mag"
  end)
  assert_true(stale_error ~= nil and stale_error.body.error:find("no longer active", 1, true),
    "delayed mag approval fails against its ended invocation session")
  assert_eq(find_call(calls, function(c) return c.body.kind == "mag.load" end), nil,
    "stale mag provenance performs no workspace load or execute")

end

local function dispatch_background(tag)
  fresh()
  write_mag_file(tag .. "-write", tag .. ".mag", READ_ONLY_MAG)
  _test.calls_clear()
  execute_mag(tag .. "-execute", tag .. ".mag")
  feed_loaded(read_only_modification())
  local ack = find_call(decode_calls(), function(c)
    return c.body.kind == "tool.result" and c.body.id == tag .. "-execute"
  end)
  assert_true(ack ~= nil and ack.body.output.run_id:match("^mag%-run%-%w[%w_-]*$") ~= nil,
    "dispatch returns an opaque background run handle")
  return ack.body.output.run_id
end

do
  local run_id = dispatch_background("status-failure-fallback")
  feed("mag", { kind = "mag.run_result", run_id = run_id, status = "failed" })
  assert_eq(registry():get(run_id).error, "mag run failed", "a failure always has a reason to show")
end

-- How long each part of a workflow worked, by MAG's clock.
do
  fresh()
  local run_id = dispatch_background("working-times")
  local function node(kind, at_ms, reason)
    feed("mag", { kind = "mag.actor_" .. kind, run_id = run_id, id = "worker.llm", at_ms = at_ms, reason = reason })
  end
  node("busy", 1000)
  node("idle", 2500)
  node("killed", 60000, "run_complete")
  at_time(100)
  invoke_tool("times", "mag-status", { run_id = run_id })
  assert_eq(type(tool_result("times").body.output.run.updated_at), "string", "always a date")
  feed("mag", { kind = "mag.run_result", run_id = run_id, status = "completed", result = { text = "x" } })
  assert_true(relayed_lead_prompt():find("worker.llm (1.5s active)", 1, true) ~= nil)
end

-- The tree of a workflow that failed goes down to what was at work then.
for _, end_ in ipairs({ { reason = "run_failed", status = "failed" }, { reason = "killed", status = "killed" } }) do
  fresh()
  local run = register_run { nodes = {
    { path = { "build" }, members = {} }, { path = { "build", "compile" }, members = { "compile" } },
    { path = { "build", "test" }, members = { "test" } }, { path = { "report" }, members = { "report" } },
  }, actors = { { id = "compile", factory = "x" }, { id = "test", factory = "x" }, { id = "report", factory = "x" } } }
  local function node(kind, id, reason)
    feed("mag", { kind = "mag.actor_" .. kind, run_id = run.run_id, id = id, at_ms = 1000, reason = reason })
  end
  node("busy", "compile")
  node("idle", "compile")
  node("busy", "test")
  for _, id in ipairs({ "compile", "test", "report" }) do node("killed", id, end_.reason) end
  feed("mag", { kind = "mag.run_result", run_id = run.run_id, status = end_.status, error = "stopped" })
  local prompt = relayed_lead_prompt()
  assert_true(prompt:find("⊗ build (0.0s active)\n  ⊗ test (0.0s active)\n⊗ report", 1, true) ~= nil,
    end_.status .. " tree: " .. prompt:sub(-200))
end

-- What a call that still waits is told of a workflow that failed or was killed.
for _, case in ipairs({
  { name = "failed", code = "run_failed", error = "worker failed", duration_ms = 3210 },
  { name = "killed", code = "run_killed", duration_ms = 6543 },
}) do
  fresh()
  controlled_grace()
  local run_id = start_file_run("quick-" .. case.name, case.name .. ".mag")
  _test.calls_clear()
  feed("mag", { kind = "mag.run_result", run_id = run_id, status = case.name, error = case.error,
    duration_ms = case.duration_ms, metadata = { passthrough = true } })
  local body = tool_result("quick-" .. case.name).body
  assert_eq(body.error_code, case.code)
  assert_eq(body.status, case.name, case.name .. " status is preserved")
  assert_eq(body.terminal.duration_ms, case.duration_ms, case.name .. " duration is preserved")
  assert_eq(body.terminal.metadata.passthrough, true, case.name .. " passes on what MAG said")
end

do
  local run_id = dispatch_background("background-terminate")
  _test.calls_clear()
  invoke_tool("termination-request", "mag-terminate", { run_id = run_id })
  assert_eq(registry().open[run_id].status, "terminating",
    "termination marks rather than archives the run")
  assert_eq(find_call(decode_calls(), function(c)
    return c.body.kind == "tool.result" and c.body.id == "termination-request"
  end), nil, "termination stays blocked while terminating")
  _test.calls_clear()
  feed("mag", { kind = "mag.run_result", run_id = run_id, status = "killed" })
  local reply = find_call(decode_calls(), function(c)
    return c.body.kind == "tool.result" and c.body.id == "termination-request"
  end)
  assert_eq(reply.body.output.status, "killed")
end

-- A stop that nobody confirms ends the call; how the workflow ended is then told
-- to the lead like any other.
do
  local run_id = dispatch_background("unconfirmed-stop")
  local give_up
  on_deadline = function(delay_ms, callback) assert_eq(delay_ms, STOP_MS); give_up = callback end
  _test.calls_clear()
  invoke_tool("unconfirmed", "mag-terminate", { run_id = run_id })
  assert_eq(tool_result("unconfirmed"), nil, "the call waits until the workflow has ended")
  give_up()
  assert_true(tool_result("unconfirmed").body.error:find("timed out", 1, true) ~= nil)
  _test.calls_clear()
  feed("mag", { kind = "mag.run_result", run_id = run_id, status = "killed" })
  assert_eq(tool_result("unconfirmed"), nil, "a call is answered once")
  assert_true(has_relayed_lead_turn(), "the lead learns how it ended")
end

-- Who stopped a run decides whether the request that started it is interrupted.
for _, case in ipairs({
  { stop = "agent", result = "killed", status = "success" },
  { stop = "user", result = "killed", status = "interrupted" },
  { stop = "user first", result = "killed", status = "interrupted" },
  { stop = "all", result = "failed", status = "error" },
  { stop = "none", result = "killed", status = "interrupted" },
  { stop = "none", result = "failed", status = "error" },
  { stop = "agent", result = "failed", status = "error" },
}) do
  local label = case.stop .. "/" .. case.result
  fresh()
  local request_id = "stop-request"
  local turn = lead_turn(request_id)
  write_mag_file("stop-write", "stop.mag", READ_ONLY_MAG)
  execute_mag("stop-execute", "stop.mag")
  feed_loaded(read_only_modification())
  local run_id = assert(find_call(decode_calls(), function(c)
    return c.body.kind == "mag.execute" end)).body.run_id
  if case.stop:match("^user") then
    feed("nefor-tui", { kind = "chat.workflows.terminate_requested", scope = "one", run_id = run_id })
  elseif case.stop == "all" then
    feed("nefor-tui", { kind = "chat.interrupt_all" })
  end
  if case.stop == "agent" or case.stop == "user first" then
    invoke_tool("stop-call", "mag-terminate", { run_id = run_id })
  end
  feed("mag", { kind = "mag.run_result", run_id = run_id, status = case.result })
  turn.answer("answered")
  local completed = assert(find_call(decode_calls(), function(c)
    return c.body.kind == "agentic_loop.request_completed" and c.body.request_id == request_id end), label)
  assert_eq(completed.body.status, case.status, label .. " request status")
end

-- A saved workflow may have no ending, or a failure, under an ID used again by exec.
do
  fresh()
  for _, body in ipairs({
    protocol.workflow_started { run_id = "unfinished", request_ids = { "again" } },
    protocol.workflow_started { run_id = "failed", request_ids = { "again" } },
    protocol.workflow_ended { run_id = "failed", request_ids = { "again" }, status = "failed",
      run_name = "previous", error = "old failure", for_lead = true,
      failure = { status = "error", error = { code = "mag_run_failed", message = "old failure" } } },
  }) do
    local entry = make_entry("step", body, "lead-workflow")
    entry.historical = true
    agentic_loop.receive_msg(entry)
    lw.receive_msg(entry)
  end
  assert_eq(#decode_calls(), 0, "saved workflows do not wake the lead")
  lead_turn("again").answer("new answer")
  local ends = find_calls(decode_calls(), function(c) return c.body.kind == "agentic_loop.request_completed" end)
  assert_eq(#ends, 1)
  assert_eq(ends[1].body.request_id, "again")
  assert_eq(ends[1].body.status, "success")
  assert_eq(ends[1].body.answer, "new answer")
end

do
  fresh()
  lead_turn("compiling")
  write_mag_file("compile-write", "compile.mag", READ_ONLY_MAG)
  execute_mag("compile-call", "compile.mag")
  agentic_loop.receive_msg(make_entry("step", protocol.stop_requests { request_ids = { "compiling" },
    error = { code = "plugin_terminated", message = "provider gone" } }, "nefor-tui"))
  drain()
  feed_loaded(read_only_modification())
  assert_eq(gate.answers["compile-call"], nil, "a late compilation cannot invite approval")
  assert_eq(find_call(decode_calls(), function(c) return c.body.kind == "mag.execute" end), nil)
  gate.prepared["compile-call"] = nil
end

-- The receipt lets the lead answer immediately. Exec must still wait for MAG.
for _, first in ipairs({ "lead", "workflow" }) do
  fresh()
  local frames, flushes, exit = {}, 0, nil
  local exec = require("frontend.exec").new {
    loop = agentic_loop, tool_readiness = {}, shutdown = { stop = function(code) exit = code end },
  }
  local turn
  exec.bind(function(frame) frames[#frames + 1] = frame end, function(body)
    if body.kind == "chat.input.submit" then turn = lead_turn(body.submission_id)
    else
      agentic_loop.receive_msg(make_entry("step", body, "nefor-tui"))
      feed("nefor-tui", body)
    end
  end, nil, function() flushes = flushes + 1 end)
  exec.opened(sessions.current_id())
  local readiness = require("libs.startup-readiness")
  local wait = readiness.wait
  readiness.wait = function(opts) opts.on_ready() end
  exec.listen(error)
  readiness.wait = wait
  exec.receive { type = "control", request_id = "pending", control = { type = "prompt", text = "lead task" } }
  write_mag_file("pending-write", "pending.mag", READ_ONLY_MAG)
  execute_mag("pending-call", "pending.mag")
  feed_loaded(read_only_modification())
  assert(tool_result("pending-call"))
  local run_id = assert(find_call(decode_calls(), function(c) return c.body.kind == "mag.execute" end)).body.run_id
  local started, receipt
  for i, row in ipairs(decode_calls()) do
    if row.body.kind == protocol.workflow_started.kind and row.body.run_id == run_id then
      assert_eq(row.from, "lead-workflow")
      assert_eq(row.body.request_ids[1], "pending")
      started = i
    elseif row.body.kind == "tool.result" and row.body.id == "pending-call" then receipt = i end
  end
  assert_true(started and receipt and started < receipt, "the workflow holds the request before the receipt")
  local function finish(who)
    if who == "lead" then turn.answer("answered")
    else feed("mag", { kind = "mag.run_result", run_id = run_id, status = "killed" }) end
    local ends = find_calls(decode_calls(), function(c) return c.body.kind == "agentic_loop.request_completed" end)
    for _, c in ipairs(ends) do exec.observe(c.body) end
    return #ends
  end
  if first == "lead" then assert_eq(finish(first), 0, "a receipt is not a result") end
  exec.receive { type = "shutdown" }
  if first == "workflow" then assert_eq(finish(first), 0, "the turn still holds the request") end
  assert_eq(flushes, 0)
  assert_eq(exit, nil)
  assert_eq(finish(first == "lead" and "workflow" or "lead"), 1)
  assert_eq(frames[#frames].type, "turn_finished")
  assert_eq(frames[#frames].status, "interrupted")
  assert_eq(flushes, 1)
  exec.flushed()
  assert_eq(exit, nil)
  exec.receive { type = "flush_received" }
  assert_eq(exit, 0)
end

-- Malformed, unknown, wrong-session, and expired handles fail directly.
do
  fresh()
  for _, case in ipairs({
    { id = "malformed", run_id = "bad handle", code = "run_malformed" },
    { id = "unknown", run_id = "mag-run-rg-1-2-3", code = "run_unknown" },
  }) do
    invoke_tool(case.id, "mag-status", { run_id = case.run_id })
    local reply = find_call(decode_calls(), function(c)
      return c.body.kind == "tool.result" and c.body.id == case.id
    end)
    assert_true(reply ~= nil and reply.body.output.status == case.code,
      case.code .. " is returned directly")
    _test.calls_clear()
  end

  fresh()
  local kept = {}
  for i = 1, 65 do
    kept[i] = register_run { name = "boundary-" .. i }.run_id
    registry():close(registry():get(kept[i]), "completed")
  end
  assert_eq(#registry().ended, 64, "the 64 newest ended workflows are kept")
  assert_true(registry():get(kept[2]) ~= nil and registry():get(kept[65]) ~= nil, "the oldest one goes first")
  invoke_tool("expired", "mag-status", { run_id = kept[1] })
  assert_eq(tool_result("expired").body.output.status, "run_expired", "a forgotten workflow is said to be too old")
end

-- Build routing is shared by preview and apply; diagnostic status cannot
-- resurrect canceled work. The cold-path suite above remains opt-out coverage.
for _, status in ipairs({ "miss", "hit" }) do
  for _, action in ipairs({ "compile", "apply" }) do
    fresh()
    configure { project_build = { cache_dir = "/persistent/cache" },
      dependency_module_roots = { "/immutable/modules" } }
    write_mag_file("build-write", "build.mag", READ_ONLY_MAG)
    _test.calls_clear()
    invoke_tool("build-request", action == "compile" and "mag-preview" or "mag-apply",
      { file = "build.mag" })
    local load = find_call(decode_calls(), function(c) return c.body.kind == "mag.build" end)
    assert_true(load ~= nil, action .. " opts into project build")
    local ws = workspace_store.lead_workspace(sessions.current_id())
    assert_eq(load.body.project_root, ws, "the caller's workspace is the project root")
    assert_eq(load.body.cache_dir, "/persistent/cache", "composition-selected cache")
    assert_eq(load.body.module_roots[1], "/immutable/modules", "ordered dependency roots")
    assert_eq(load.body.no_cache, false, "cache enabled by default")
    assert_eq(load.body.entry, "build.mag", "relative file entry")
    feed("tool-gate", { kind = "lead-workflow.tool.cancel", id = "build-request" })
    _test.calls_clear()
    feed("mag", { kind = "mag.loaded", in_reply_to = load.body.id,
      build = { status = status }, hash = "sha256:test",
      artifact = envelope_from_modification(read_only_modification()) })
    assert_eq(find_call(decode_calls(), function(c)
      return c.body.kind == "mag.execute" or c.body.kind == "mag.apply"
    end), nil, "late " .. status .. " cannot execute canceled " .. action)
  end
end

do
  local workspace = workspace_store
  local ws = assert(workspace.ensure_project(workspace.lead_workspace("manifest-test")))
  local path = ws .. "/mag.toml"
  local file = assert(io.open(path, "r"))
  assert_eq(file:read("*a"), "version = 1\n", "minimal project created")
  file:close()
  file = assert(io.open(path, "w")); file:write("invalid authored manifest"); file:close()
  assert(workspace.ensure_project(ws))
  file = assert(io.open(path, "r"))
  assert_eq(file:read("*a"), "invalid authored manifest", "authored manifest is never repaired")
  file:close()
  assert_eq(mag_workspace.compile_request("cold", ws, "x.mag", {}, nil).kind,
    "mag.load", "helper preserves explicit cold opt-out")
  for _, options in ipairs({ true, { cache_dir = "relative" },
      { cache_dir = "/cache", no_cache = "yes" } }) do
    local value, err = mag_workspace.project_build_options(options)
    assert_eq(value, nil, "invalid policy rejected")
    assert_eq(err.code, "invalid_project_build")
  end
end

for _, action in ipairs({ "compile", "apply" }) do
  fresh()
  configure { project_build = { cache_dir = "/persistent/cache" } }
  write_mag_file("build-success-write", "build.mag", READ_ONLY_MAG)
  _test.calls_clear()
  invoke_tool("build-success", action == "compile" and "mag-preview" or "mag-apply",
    { file = "build.mag" })
  local load = find_call(decode_calls(), function(c) return c.body.kind == "mag.build" end)
  feed("mag", { kind = "mag.loaded", in_reply_to = load.body.id,
    build = { status = "hit" }, hash = "sha256:test", factories = KERNEL_FACTORIES,
    factory_contracts = factory_contracts(),
    artifact = envelope_from_modification(read_only_modification()) })
  local execute = find_call(decode_calls(), function(c) return c.body.kind == "mag.execute" end)
  if action == "compile" then
    assert_eq(execute, nil, "build preview never executes")
    assert_true(tool_result("build-success") ~= nil, "build preview replies")
  else
    assert_true(execute ~= nil, "build " .. action .. " submits retained artifact")
    assert_eq(execute.body.model_snapshot.model, "snapshot-model", "snapshot remains execution-only")
    assert_eq(load.body.model_snapshot, nil, "live snapshot is not a build input")
  end
end

-- Stub the TUI host only; use the shared chat controller for the transcript.
tui = { now_ms = function() return 1000 end }
local controller = require("frontend.chat.controller")
local reduce = controller.build()
local chat = setmetatable({}, { __index = function(_, kind)
  return function(msg, state)
    msg.kind = kind
    return reduce(msg, state)
  end
end })

-- However a workflow ends, the agent that started it gets one result. It can
-- come before the batch that says the workflow started, while a slower call of
-- that batch runs; the agent still waits for its other workflow, and only that.
for _, status in ipairs({ "completed", "failed", "killed" }) do
  fresh()
  local parent_id = register_run {}.run_id
  local child = register_run { by = { run_id = parent_id, call_id = "child-invocation" } }
  local child_id = child.run_id
  if status == "killed" then registry():stopping(child, "mag-terminate") end
  local terminal = { kind = "mag.run_result", run_id = child_id, status = status }
  if status == "completed" then terminal.result = { text = "child result" } else terminal.error = status end
  feed("mag", terminal)
  feed("mag", terminal)
  local replies = find_calls(decode_calls(), function(c) return c.body.kind == "mag.deferred_reply" end)
  assert_eq(#replies, 1, status .. " child delivers once")
  assert_eq(replies[1].body.id, "child-invocation")

  local decided
  local receive = require("nodes.nudges").new(function(done) decided = done.output.value end)
  local function inbox(tag, value)
    receive { kind = "graph.node.nudges", run_id = "run", node_id = "worker", firing_id = "firing",
      params = { one_shot = true }, input = { constructor = tag, value = value } }
    return decided[1].constructor, decided[2].value
  end
  local function started(id) return { settlement = { constructor = "Started", value = id } } end
  local answer = { constructor = "Ok", value = "answer" }
  inbox("Prompt", "task")
  inbox("WorkflowResult", replies[1].body.value)
  local _, resumed = inbox("Results", { results = { started("child"), started("other") } })
  assert_eq(#resumed.value.following, 1, status .. " reaches the agent with the batch")
  assert_eq(resumed.value.following[1].value, replies[1].body.value)
  assert_eq(inbox("Answer", answer), "Pending", "the other workflow still runs")
  local _, woken = inbox("WorkflowResult", { text = "other" })
  assert_eq(#woken.value, 1, "only the other result is new")
  assert_eq(inbox("Answer", answer), "Answer")
end

-- A workflow that outlives the agent that started it ends without a word when
-- the agent was stopped on purpose.
for _, reason in ipairs({ "user-tui-termination", "mag-terminate" }) do
  fresh()
  local parent = register_run {}
  local parent_id = parent.run_id
  local child_id = register_run { by = { run_id = parent_id, call_id = "child-invocation" } }.run_id
  registry():stopping(parent, reason)
  feed("mag", { kind = "mag.run_result", run_id = parent_id, status = "killed" })
  _test.calls_clear()
  feed("mag", { kind = "mag.run_result", run_id = child_id, status = "completed", result = { text = "late" } })
  assert_eq(find_call(decode_calls(), function(c)
    return c.body.kind == "chat.error.append" or c.body.kind == "mag.deferred_reply"
  end), nil, reason .. ": nobody waits for the result")
end

-- Show one error if the owner is gone at completion or the delivery receipt
-- is negative, even when the parent terminal crosses the receipt in flight.
for _, order in ipairs({ "receipt-first", "parent-first", "owner-gone" }) do
  fresh()
  local request = "request-delivery-rejected"
  local turn = lead_turn(request)
  local parent = register_run { request_ids = { request } }
  -- The parent answers its waiting call directly; no further lead turn is due.
  parent.call = { settled = function() return false end, ok = function() end }
  local parent_id = parent.run_id
  local child_id = register_run { request_ids = { request },
    by = { run_id = parent_id, call_id = "child-invocation" } }.run_id
  local terminal = { kind = "mag.run_result", run_id = child_id,
    status = "completed", result = { text = "child result" } }
  local parent_terminal = { kind = "mag.run_result", run_id = parent_id,
    status = "completed", result = { text = "parent result" } }
  local receipt = { kind = "mag.deferred_reply_received", id = "child-invocation", accepted = false }
  turn.answer("lead answer")
  if order == "owner-gone" then
    feed("mag", parent_terminal)
    feed("mag", terminal)
    assert_eq(find_call(decode_calls(), function(c) return c.body.kind == "mag.deferred_reply" end), nil,
      "no attempt to deliver to a gone owner")
  else
    feed("mag", terminal)
    assert_true(find_call(decode_calls(), function(c)
      return c.body.kind == "mag.deferred_reply" and c.body.id == "child-invocation"
    end) ~= nil, "completion uses the issuing invocation")
    _test.calls_clear()
    if order == "parent-first" then feed("mag", parent_terminal) else feed("mag", receipt) end
    local terminal_before_rejection = find_call(decode_calls(), function(c)
      return c.body.kind == "agentic_loop.request_completed"
    end)
    assert_eq(terminal_before_rejection ~= nil, order == "parent-first",
      "a parent terminal does not wait for an acknowledgement")
    if order == "parent-first" then feed("mag", receipt) else feed("mag", parent_terminal) end
  end
  feed("mag", receipt)
  feed("mag", terminal)
  local calls = decode_calls()
  assert_eq(find_call(calls, function(c) return c.body.kind == "mag.interrupt_run" end), nil,
    "rejected delivery does not cancel other request work")
  local completions = find_calls(calls, function(c) return c.body.kind == "agentic_loop.request_completed" end)
  assert_eq(#completions, 1, "the request settles once")
  assert_eq(completions[1].body.answer, "lead answer")
  if order == "parent-first" then
    assert_eq(completions[1].body.status, "success", "a later rejection does not replace a published terminal")
  else
    assert_eq(completions[1].body.status, "error")
    assert_eq(completions[1].body.error.code, "completion_undeliverable")
    assert_eq(completions[1].body.error.run_id, child_id)
  end

  local notices = find_calls(calls, function(c) return c.body.kind == "chat.error.append" end)
  assert_eq(#notices, 1, "one visible error even after repeating the receipt and terminal")
  assert_eq(notices[1].target, "nefor-tui")
  local notice = notices[1].body
  assert_true(not json.encode(notice):find("child result", 1, true), "child payload is not visible")
  local state = chat["conversation.active.changed"]({
    kind = "conversation.active.changed", conversation_id = "lead",
  }, require("frontend.chat.state").new { turn_started_at = 1 })
  local project = chat["conversation.projection.delta"]
  local function delta(change)
    state = project({ kind = "conversation.projection.delta", conversation_id = "lead", change = change }, state)
  end
  delta { kind = "turn_started", turn_id = "lead-turn", run_id = parent_id }
  state = chat["chat.input.submit"]({ _event_source = "startup", text = "another prompt",
    submission_id = "next" }, state)
  local queued = state.entries[1]
  local function check_queued_input()
    assert_eq(state.sent_entry_id, queued.local_id, "the queued submission still awaits its echo")
    assert_eq(#state.sent_submission_ids, 1, "exactly one submission awaits its echo")
    assert_eq(state.sent_submission_ids[1], "next", "the pending submission ID is unchanged")
    assert_eq(state.entries[1].local_id, queued.local_id, "the queued input stays in place")
    assert_eq(state.entries[1].text, "another prompt", "the queued input text is unchanged")
  end

  state = chat[notice.kind](notice, state)
  assert_eq(state.entries[2].kind, "error")
  assert_eq(state.entries[2].title, "Detached result undeliverable")
  assert_true(state.awaiting_answer and state.turn_started_at == 1,
    "the detached notice does not settle the active turn")
  check_queued_input()


  delta { kind = "message_started", turn_id = "lead-turn",
    message = { id = "answer", turn_id = "lead-turn", role = "assistant" } }
  delta { kind = "content_chunk_appended", message_id = "answer",
    chunk = { kind = "text", data = completions[1].body.answer } }
  assert_eq(state.active_turn_id, "lead-turn", "streaming leaves the turn active")
  local answer_index = assert(state.in_flight, "the answer is in flight before the terminal")
  assert_eq(state.entries[answer_index].streaming, true)

  delta { kind = "turn_completed", turn_id = "lead-turn", run_id = parent_id,
    terminal = { duration_ms = 42 } }
  assert_eq(state.active_turn_id, nil, "the lead terminal clears the active turn")
  assert_eq(state.in_flight, nil, "the lead terminal clears the in-flight answer")
  local answer = state.entries[answer_index]
  assert_eq(answer.streaming, false, "the in-flight answer becomes a finalized transcript row")
  assert_eq(answer.message_id, "answer")
  assert_eq(answer.turn_id, "lead-turn")
  assert_eq(answer.text, "lead answer")
  assert_eq(answer.duration_ms, 42, "the finalized answer carries canonical terminal metadata")
  local errors = 0
  for _, entry in ipairs(state.entries) do
    if entry.kind == "error" then errors = errors + 1 end
  end
  assert_eq(errors, 1, "exactly one notice survives ordinary turn completion")
  assert_eq(state.entries[2].title, "Detached result undeliverable")
  check_queued_input()
end

local function observe_loss(kind, peer)
  local function noop() end
  local observe = require("runtime.process_loss") {
    tools = { files = { dependency_lost = noop }, gate = {}, actions = { on_process_observation = noop } },
    providers = {}, shutdown = { input_closed = function() return false end, stopping = function() return true end, exited = noop },
  }
  observe { kind = kind, peer = peer, outcome = { kind = "clean_exit" } }
  drain()
end

-- The gate's process going away is not the workflow's to act on: MAG, which
-- still holds the run, settles it.
do
  fresh()
  local run_id = register_run { request_ids = { "gate-delivery-request" } }.run_id
  feed("mag", { kind = "mag.run_started", run_id = run_id })
  _test.calls_clear()
  for _, signal in ipairs({ "transport_error", "exit" }) do
    observe_loss(signal, "tool-gate")
    assert_eq(#decode_calls(), 0, "native gate loss must not interrupt MAG out of band")
  end
  assert_eq(registry():get(run_id).status, "running")
end

-- A frontend failure does not invalidate the tool workflow.
for _, body in ipairs({
  { kind = "transport_error", peer = "nefor-tui" },
  { kind = "exit", peer = "nefor-tui" },
}) do
  fresh()
  local run_id = register_run {}.run_id
  feed("mag", { kind = "mag.run_started", run_id = run_id })
  _test.calls_clear()
  observe_loss(body.kind, body.peer)
  assert_eq(#decode_calls(), 0, "unrelated destination must not settle calls or interrupt runs")
  assert_eq(registry():get(run_id).status, "running")
  feed("mag", { kind = "mag.run_result", run_id = run_id, status = "completed",
    result = { text = "survived" } })
  assert_eq(registry():get(run_id).status, "completed")
end

-- The live capability observation, not process exit timing, reconciles
-- MAG's loss.
for _, kind in ipairs({ "transport_error", "exit" }) do
  fresh()
  local run_id = register_run { request_ids = { "delivery-request" } }.run_id
  feed("mag", { kind = "mag.run_started", run_id = run_id })
  _test.calls_clear()
  observe_loss(kind, "mag")
  assert_eq(registry():get(run_id).status, "unknown")
  _test.calls_clear()
  observe_loss(kind, "mag")
  assert_eq(#find_calls(decode_calls(), function(c) return c.body.kind ~= protocol.mag_lost.kind end), 0, "duplicate uncertainty is inert")
end

-- The gate can hold a safe assessment across MAG delivery loss, even when
-- the session does not change. That approval must not launch work afterward.
do
  fresh()
  local creator = invocation(sessions.current_id(), "lead")
  local request = { kind = "lead-workflow.tool.prepare", id = "stale-apply", name = "mag-apply",
    args = { file = "stale.mag", content = READ_ONLY_MAG }, approval_policy = "Default",
    caller_id = creator.capability_id, from = creator.actor_id, invocation = creator }
  lw.receive_msg(make_entry("tool-gate", request))
  feed_loaded(read_only_modification())
  local prepared = assert(find_call(decode_calls(), function(c)
    return c.body.kind == "tool.prepared" and c.body.id == request.id
  end))
  assert_eq(prepared.body.decision, "safe")
  _test.calls_clear()

  observe_loss("transport_error", "mag")
  local session_id = sessions.current_id()
  assert_eq(sessions.current_id(), session_id, "loss does not end the session")
  _test.calls_clear()

  request.kind = "lead-workflow.tool.invoke"
  lw.receive_msg(make_entry("tool-gate", request))
  assert_eq(find_call(decode_calls(), function(c) return c.body.kind == "mag.execute" end), nil,
    "stale assessed mag-apply must not send mag.execute")
  assert_eq(assert(tool_result(request.id)).body.error,
    "mag-apply: MAG execution authority was lost after this call was prepared; the workflow was not started")
  _test.calls_clear()
end

-- A stop the person already asked for still counts when a plugin disappears
-- before MAG confirms it.
do
  fresh()
  local turn = lead_turn("stop-first")
  local run = register_run { request_ids = { "stop-first" } }
  turn.answer("done")
  feed("nefor-tui", { kind = "chat.workflows.terminate_requested", scope = "one", run_id = run.run_id })
  feed("example-agent", protocol.capability_lost { authority = "actions", message = "gone", interrupt_workflows = true })
  feed("mag", { kind = "mag.run_result", run_id = run.run_id, status = "killed" })
  local ends = find_calls(decode_calls(), function(c) return c.body.kind == protocol.request_completed.kind end)
  assert_eq(#ends, 1)
  assert_eq(ends[1].body.status, "interrupted")
end

-- MAG authority loss finalizes registry handles and whole requests without
-- inventing a kernel terminal.
do
  fresh()
  local request_id = "request-authority-lost"
  local turn = lead_turn(request_id)
  local run_id = register_run { request_ids = { request_id } }.run_id
  turn.answer("stale success")
  _test.calls_clear()

  feed("example-agent", protocol.mag_lost { message = "MAG process disappeared" })
  feed("example-agent", protocol.mag_lost { message = "duplicate death" })
  local calls = decode_calls()
  local completed = find_call(calls, function(c)
    return c.body.kind == "agentic_loop.request_completed" and c.body.request_id == request_id
  end)
  assert_true(completed ~= nil, "accepted request receives durable completion")
  assert_eq(completed.body.status, "error")
  assert_eq(completed.body.error.code, "mag_authority_lost")
  assert_eq(completed.body.error.outcome, "unknown")
  assert_eq(find_call(calls, function(c) return c.body.kind == "mag.run_result" end), nil,
    "surviving lifecycle owners never fabricate mag.run_result")
  local retained = registry():get(run_id)
  assert_eq(retained.status, "unknown")
  assert_eq(retained.error, "MAG process disappeared", "the first loss is the one that counts")
  assert_eq(next(registry().open), nil)

  _test.calls_clear()
  feed("mag", { kind = "mag.run_result", run_id = run_id, status = "completed" })
  assert_eq(#decode_calls(), 0, "late terminals cannot reclassify authority loss")
end

-- A reply that can't be encoded ends the call with an error and leaves later
-- calls usable.
do
  fresh()
  local encode = json.encode
  json.encode = function(value)
    if value.body and value.body.kind == "tool.result" and value.body.output then
      return nil, "encoding rejected by test boundary"
    end
    return encode(value)
  end
  invoke_tool("encoding-status", "mag-status", {})
  json.encode = encode
  local result = assert(tool_result("encoding-status"))
  assert_true(result.body.error:find("prior effects are unknown", 1, true) ~= nil)
  _test.calls_clear()
  at_time(real_time() + 100)
  invoke_tool("next-status", "mag-status", {})
  assert_true(assert(tool_result("next-status")).body.error == nil, "subsequent work succeeds")
end

do
  fresh()
  local run_id = register_run { name = string.char(255) }.run_id
  invoke_tool("invalid-utf8-result", "mag-status", {run_id = run_id})
  local result = assert(tool_result("invalid-utf8-result"))
  assert_eq(result.body.error_code, "output_rejected", "the error names the call it answers")
  _test.calls_clear()
  invoke_tool("usable-status", "mag-status", {run_id = "unknown"})
  assert_true(tool_result("usable-status") ~= nil)
end


local function agent_actors(id)
  return { { id = id .. ".llm", factory = "nefor.factory.llm" }, { id = id .. ".run-tool", factory = "nefor.factory.run-tool" } }
end

-- The shape `nefor.llm` lowers an agent to: an owner node with one child node
-- per member actor.
local function agent_nodes(prefix, id)
  local function path(...)
    local out = {}
    for _, name in ipairs(prefix) do out[#out + 1] = name end
    for _, name in ipairs({ ... }) do out[#out + 1] = name end
    return out
  end
  return {
    { path = path(id), members = {} },
    { path = path(id, "llm"), members = { id .. ".llm" } },
    { path = path(id, "run-tool"), members = { id .. ".run-tool" } },
  }
end

local function register_node_run(run_id, actors, nodes)
  return register_run { run_id = run_id, name = run_id, actors = actors, nodes = nodes }
end

local function node_call(run_id, actor_id)
  return { invocation = invocation(sessions.current_id(), "subagent",
    "scope-" .. run_id .. "/cap-" .. actor_id:gsub("[^%w]", "-"), actor_id, run_id) }
end

local function read_all(path)
  local handle = assert(io.open(path, "r"))
  local content = handle:read("*a")
  handle:close()
  return content
end

-- The lead keeps one workspace for the session although every turn is a new
-- run; any other caller's workspace follows its run and node path.
do
  fresh()
  local session_id = sessions.current_id()
  local session_dir = workspace_store.session_dir(session_id)
  local lead_dir = workspace_store.lead_workspace(session_id)
  assert_eq(lead_dir, session_dir .. "/lead", "the lead's workspace is a stable session folder")
  assert_true(not nefor.fs.exists(lead_dir), "no workspace exists before its first write")

  invoke_tool_with_metadata("lead-turn-1", "mag-write-file",
    { file = "plan.mag", new_string = "turn one" },
    { invocation = invocation(session_id, "lead", "r1/cap-1", "lead.run-tool", "chat-run-1") })
  assert_eq(tool_result("lead-turn-1").body.output.source_path, lead_dir .. "/plan.mag",
    "the lead writes into its own folder")
  invoke_tool_with_metadata("lead-turn-2", "mag-write-file",
    { file = "plan.mag", old_string = "one", new_string = "two" },
    { invocation = invocation(session_id, "lead", "r2/cap-1", "lead.run-tool", "chat-run-2") })
  assert_eq(tool_result("lead-turn-2").body.output.operation, "edited",
    "a later turn's run still sees the file an earlier turn wrote")
  invoke_tool("lead-direct", "mag-write-file",
    { file = "plan.mag", old_string = "two", new_string = "three" })
  assert_eq(read_all(lead_dir .. "/plan.mag"), "turn three",
    "a direct lead call resolves to the same workspace")
  assert_eq(read_all(lead_dir .. "/mag.toml"), "version = 1\n",
    "the first write makes the workspace a compilable project")

  local inventory = agent_actors("reviewer")
  local nodes = { { path = { "review-stage" }, members = {} } }
  for _, node in ipairs(agent_nodes({ "review-stage" }, "reviewer")) do nodes[#nodes + 1] = node end
  register_node_run("mag-run-alpha", inventory, nodes)
  local expected = session_dir .. "/runs/mag-run-alpha/review-stage/reviewer"
  assert_true(not nefor.fs.exists(session_dir .. "/runs/mag-run-alpha"),
    "registering a run creates no workspace folder")

  invoke_tool_with_metadata("agent-missing", "mag-preview", { file = "plan.mag" },
    node_call("mag-run-alpha", "reviewer.run-tool"))
  assert_eq(tool_result("agent-missing").body.error, "mag-preview: source unavailable: plan.mag",
    "a workspace that was never written is an ordinary missing file")
  assert_true(not nefor.fs.exists(session_dir .. "/runs/mag-run-alpha"),
    "reading does not create the folder")

  invoke_tool_with_metadata("agent-write", "mag-write-file",
    { file = "plan.mag", new_string = "reviewer plan" },
    node_call("mag-run-alpha", "reviewer.run-tool"))
  local written = tool_result("agent-write").body.output
  assert_eq(written.operation, "created",
    "an agent's file does not collide with the lead's file of the same name")
  assert_eq(written.source_path, expected .. "/plan.mag",
    "the workspace is the node containing the calling actor's row, not that row")
  assert_eq(read_all(lead_dir .. "/plan.mag"), "turn three", "the lead's file is untouched")

  -- The same agent id in another run is another agent.
  register_node_run("mag-run-beta", agent_actors("reviewer"), nodes)
  invoke_tool_with_metadata("other-run-write", "mag-write-file",
    { file = "plan.mag", new_string = "beta plan" },
    node_call("mag-run-beta", "reviewer.run-tool"))
  assert_eq(tool_result("other-run-write").body.output.source_path,
    session_dir .. "/runs/mag-run-beta/review-stage/reviewer/plan.mag",
    "runs key the top level, so equal node paths in two runs stay apart")
  assert_eq(read_all(expected .. "/plan.mag"), "reviewer plan", "the first run's file is untouched")

  -- A calling actor whose node is top-level has no containing node: its own
  -- node is its workspace.
  register_node_run("mag-run-flat", agent_actors("worker"),
    { { path = { "worker" }, members = { "worker.llm", "worker.run-tool" } } })
  invoke_tool_with_metadata("flat-write", "mag-write-file",
    { file = "a.mag", new_string = "flat" }, node_call("mag-run-flat", "worker.run-tool"))
  assert_eq(tool_result("flat-write").body.output.source_path,
    session_dir .. "/runs/mag-run-flat/worker/a.mag",
    "a top-level node is its own workspace")

  -- A run without declared nodes projects each actor as its own top-level
  -- row, so the same rule applies.
  register_node_run("mag-run-rows", agent_actors("solo"), {})
  invoke_tool_with_metadata("rows-write", "mag-write-file",
    { file = "a.mag", new_string = "rows" }, node_call("mag-run-rows", "solo.run-tool"))
  assert_eq(tool_result("rows-write").body.output.source_path,
    session_dir .. "/runs/mag-run-rows/solo.run-tool/a.mag",
    "an undeclared actor row is a top-level node like any other")

  invoke_tool_with_metadata("unknown-run", "mag-write-file",
    { file = "a.mag", new_string = "x" }, node_call("mag-run-missing", "reviewer.run-tool"))
  assert_true(tool_result("unknown-run").body.error:find(
      "workspace unavailable: the calling node's run is not known: mag-run-missing", 1, true) ~= nil,
    "a caller in an untracked run gets no guessed workspace")
  invoke_tool_with_metadata("unknown-actor", "mag-write-file",
    { file = "a.mag", new_string = "x" }, node_call("mag-run-alpha", "stranger.run-tool"))
  assert_true(tool_result("unknown-actor").body.error:find("has no workflow node", 1, true) ~= nil,
    "an actor outside the run's tree gets no guessed workspace")
end

-- Isolation: no path reaches another caller's workspace.
do
  fresh()
  local session_dir = workspace_store.session_dir(sessions.current_id())
  local nodes = {}
  for _, id in ipairs({ "alice", "bob" }) do
    for _, node in ipairs(agent_nodes({}, id)) do nodes[#nodes + 1] = node end
  end
  local inventory = agent_actors("alice")
  for _, entry in ipairs(agent_actors("bob")) do inventory[#inventory + 1] = entry end
  register_node_run("mag-run-pair", inventory, nodes)
  local alice = node_call("mag-run-pair", "alice.run-tool")
  local bob = node_call("mag-run-pair", "bob.run-tool")
  local alice_dir = session_dir .. "/runs/mag-run-pair/alice"
  local bob_dir = session_dir .. "/runs/mag-run-pair/bob"

  invoke_tool_with_metadata("alice-write", "mag-write-file",
    { file = "secret.mag", new_string = "alice only" }, alice)
  assert_eq(tool_result("alice-write").body.output.source_path, alice_dir .. "/secret.mag")

  invoke_tool_with_metadata("bob-preview", "mag-preview", { file = "secret.mag" }, bob)
  assert_eq(tool_result("bob-preview").body.error, "mag-preview: source unavailable: secret.mag",
    "another agent's file is not visible by name")
  invoke_tool_with_metadata("bob-apply", "mag-apply", { file = "secret.mag" }, bob)
  assert_eq(tool_result("bob-apply").body.error, "mag-apply: source unavailable: secret.mag",
    "another agent's file cannot be run by name")
  invoke_tool_with_metadata("bob-edit", "mag-write-file",
    { file = "secret.mag", old_string = "alice", new_string = "bob" }, bob)
  assert_true(tool_result("bob-edit").body.error ~= nil, "another agent's file cannot be edited")

  local escapes = {
    { file = "../alice/secret.mag", message = "path traversal is not allowed" },
    { file = "./../alice/secret.mag", message = "path traversal is not allowed" },
    { file = alice_dir .. "/secret.mag", message = "absolute paths are not allowed" },
    { file = "nested//secret.mag", message = "file must be a normalized relative path" },
  }
  for index, case in ipairs(escapes) do
    for _, tool_name in ipairs({ "mag-write-file", "mag-preview", "mag-apply" }) do
      local id = "bob-escape-" .. index .. "-" .. tool_name
      local args = { file = case.file }
      if tool_name == "mag-write-file" then args.new_string = "bob was here" end
      invoke_tool_with_metadata(id, tool_name, args, bob)
      assert_true(tool_result(id).body.error:find(case.message, 1, true) ~= nil,
        tool_name .. " rejects " .. case.file)
    end
  end

  invoke_tool_with_metadata("bob-write", "mag-write-file",
    { file = "secret.mag", new_string = "bob only" }, bob)
  assert_eq(tool_result("bob-write").body.output.operation, "created",
    "the same file name in another workspace is a different file")
  assert_eq(read_all(alice_dir .. "/secret.mag"), "alice only", "the other agent's file is intact")

  assert_true(nefor.fs.symlink(alice_dir, bob_dir .. "/peer").ok, "test symlink is created")
  invoke_tool_with_metadata("bob-symlink", "mag-write-file",
    { file = "peer/secret.mag", new_string = "through a link" }, bob)
  assert_true(tool_result("bob-symlink").body.error:find("symlink paths are not allowed", 1, true) ~= nil,
    "a symlink inside a workspace does not lead into another one")

  -- A node folder that is itself a link would move the whole workspace.
  local carol_nodes = agent_nodes({}, "carol")
  register_node_run("mag-run-linked", agent_actors("carol"), carol_nodes)
  assert_true(nefor.fs.mkdir_p(session_dir .. "/runs/mag-run-linked").ok)
  assert_true(nefor.fs.symlink(alice_dir, session_dir .. "/runs/mag-run-linked/carol").ok)
  for _, tool_name in ipairs({ "mag-write-file", "mag-preview", "mag-apply" }) do
    local id = "carol-" .. tool_name
    local args = { file = "secret.mag" }
    if tool_name == "mag-write-file" then args.new_string = "carol" end
    invoke_tool_with_metadata(id, tool_name, args, node_call("mag-run-linked", "carol.run-tool"))
    assert_true(tool_result(id).body.error:find("workspace is a symlink", 1, true) ~= nil,
      tool_name .. " rejects a workspace reached through a symlinked node folder")
  end
  assert_eq(read_all(alice_dir .. "/secret.mag"), "alice only", "the linked-to file is intact")
end

-- Compilation runs in the caller's workspace: it is the project root and the
-- only session-local module root, so another agent's modules are not found.
do
  fresh()
  configure { project_build = { cache_dir = "/persistent/cache" },
    dependency_module_roots = { "/immutable/modules" } }
  local session_dir = workspace_store.session_dir(sessions.current_id())
  register_node_run("mag-run-compile", agent_actors("builder"), agent_nodes({ "stage" }, "builder"))
  local builder_dir = session_dir .. "/runs/mag-run-compile/stage/builder"
  local caller = node_call("mag-run-compile", "builder.run-tool")
  write_mag_file("lead-module", "shared.mag", "let lead_only = 1")
  _test.calls_clear()
  invoke_tool_with_metadata("builder-apply", "mag-apply",
    { file = "flow.mag", content = READ_ONLY_MAG }, caller)
  local build = find_call(decode_calls(), function(c) return c.body.kind == "mag.build" end)
  assert_true(build ~= nil, "an agent's source compiles through the configured build")
  assert_eq(build.body.project_root, builder_dir, "the caller's workspace is the project root")
  assert_eq(build.body.entry, "flow.mag", "the entry stays relative to that workspace")
  assert_eq(#build.body.module_roots, 2, "module roots are the configured roots plus one workspace")
  assert_eq(build.body.module_roots[1], "/immutable/modules", "configured roots come first")
  assert_eq(build.body.module_roots[2], builder_dir,
    "the caller's own workspace is the only session-local module root")
  assert_eq(read_all(builder_dir .. "/mag.toml"), "version = 1\n",
    "the workspace has its own project manifest")
  assert_true(not nefor.fs.exists(builder_dir .. "/shared.mag"),
    "the lead's session-local module is not in the agent's module root")
end

-- Nested runs and template expansion: an agent that applies a workflow keeps
-- its workspace under its own run, the new run's agents get folders under the
-- new run, and a materialized agent's folder follows its declared node path.
do
  fresh()
  local composed_with = {}
  configure({ agent_system = "agent base", compose_context = function(base, opts)
      composed_with[base] = opts
      return base .. "|workspace=" .. tostring(opts.workspace)
        .. "|parent=" .. tostring(opts.workspace_parent)
  end })
  local session_dir = workspace_store.session_dir(sessions.current_id())
  register_node_run("mag-run-outer", agent_actors("planner"), agent_nodes({}, "planner"))
  local planner = node_call("mag-run-outer", "planner.run-tool")
  _test.calls_clear()
  invoke_tool_with_metadata("planner-apply", "mag-apply",
    { file = "inner.mag", content = READ_ONLY_MAG }, planner)
  local load = find_call(decode_calls(), function(c) return c.body.kind == "mag.load" end)
  assert_eq(load.body.source_dir, session_dir .. "/runs/mag-run-outer/planner",
    "the applying agent compiles in its own workspace")

  local worker_nodes = { { path = { "fan-out" }, members = { "source" } } }
  for _, node in ipairs(agent_nodes({ "fan-out" }, "worker")) do
    worker_nodes[#worker_nodes + 1] = node
  end
  local function packed(value) return { ["$mag"] = "packed-value", value = value } end
  feed("mag", {
    kind = "mag.loaded", in_reply_to = load.body.id, hash = "sha256:nested",
    factories = KERNEL_FACTORIES, factory_contracts = factory_contracts(),
    artifact = { format = "nefor.mag", version = 4, kind = "program", program = {
      initial = {
        types = {},
        actors = {
          { id = "source", factory = "nefor.factory.stub", type_arguments = {}, params = packed({}) },
          { id = "worker.llm", factory = "nefor.factory.llm", type_arguments = {},
            params = packed({ system = "worker system", tools = { "mag-write-file" } }) },
          { id = "worker.run-tool", factory = "nefor.factory.run-tool", type_arguments = {},
            params = packed({ conversation_peer = "worker.llm",
              tool_approval_policy = { constructor = "Default" } }) },
        },
        routes = {}, messages = {}, kills = {}, nodes = worker_nodes,
        result = { from = { type = {}, type_id = "test-type",
          leaves = { { port = actor_port("source", {}, "result"), steps = {} } }, through = {} } },
      },
      operations = { {
        id = "expand", on = actor_port("source", {}, "result"),
        captures = {}, expressions = {}, template = {
          -- `item` has a MAG tool and is told where its folder will be; `plain`,
          -- with only read_file, is not taught MAG and gets no run folder.
          actors = {
            { slot = "item", factory = "nefor.factory.llm", type_arguments = {}, parameter_bindings = {},
              params = packed({ system = "item system", tools = { "mag-write-file" } }) },
            { slot = "plain", factory = "nefor.factory.llm", type_arguments = {}, parameter_bindings = {},
              params = packed({ system = "plain system", tools = { "read_file" } }) },
          },
          messages = {}, kills = {}, nodes = {},
        },
      } },
    } },
  })
  local exec = find_call(decode_calls(), function(c) return c.body.kind == "mag.execute" end)
  assert_true(exec ~= nil, "the nested workflow is dispatched")
  local inner_id = exec.body.run_id
  assert_true(inner_id ~= "mag-run-outer", "the nested workflow is a new run")
  local inner_dir = session_dir .. "/runs/" .. inner_id

  assert_eq(exec.body.params_overlay["actor:10:worker.llm"].system,
    "agent base\n\n---\n\nworker system|workspace=" .. inner_dir .. "/fan-out/worker|parent=nil",
    "an agent's prompt names its own workspace")
  assert_eq(exec.body.params_overlay["operation:6:expand:template:4:item"].system,
    "agent base\n\n---\n\nitem system|workspace=nil|parent=" .. inner_dir,
    "a template agent's prompt names the run folder its workspace will sit under")
  local plain = composed_with["agent base\n\n---\n\nplain system"]
  assert_true(plain and plain.mag_context == false and plain.workspace == nil and plain.workspace_parent == nil,
    "a template agent without MAG tools is composed without MAG context or run folder")

  invoke_tool_with_metadata("inner-write", "mag-write-file",
    { file = "notes.mag", new_string = "worker" }, node_call(inner_id, "worker.run-tool"))
  assert_eq(tool_result("inner-write").body.output.source_path,
    inner_dir .. "/fan-out/worker/notes.mag", "the nested run's agent writes under the nested run")
  invoke_tool_with_metadata("outer-write", "mag-write-file",
    { file = "notes.mag", new_string = "planner" }, planner)
  assert_eq(tool_result("outer-write").body.output.source_path,
    session_dir .. "/runs/mag-run-outer/planner/notes.mag",
    "the applying agent stays under its own run")

  -- Materialization declares the instance's nodes and spawns its actors.
  local item_nodes = { { path = { "fan-out", "items:0" }, members = { "expand.result.0" } } }
  for _, node in ipairs({
    { path = { "fan-out", "items:0", "item" }, members = {} },
    { path = { "fan-out", "items:0", "item", "llm" }, members = { "expand.item.0.llm" } },
    { path = { "fan-out", "items:0", "item", "run-tool" }, members = { "expand.item.0.run-tool" } },
  }) do item_nodes[#item_nodes + 1] = node end
  feed("mag", { kind = "mag.nodes_declared", run_id = inner_id, nodes = item_nodes })
  feed("mag", { kind = "mag.actor_spawned", run_id = inner_id, id = "expand.item.0.llm",
    factory = "nefor.factory.llm", spec = { factory = "nefor.factory.llm", params = {} } })
  feed("mag", { kind = "mag.actor_spawned", run_id = inner_id, id = "expand.item.0.run-tool",
    factory = "nefor.factory.run-tool", spec = { factory = "nefor.factory.run-tool",
      params = { conversation_peer = "expand.item.0.llm" } } })
  invoke_tool_with_metadata("item-write", "mag-write-file",
    { file = "notes.mag", new_string = "item" }, node_call(inner_id, "expand.item.0.run-tool"))
  assert_eq(tool_result("item-write").body.output.source_path,
    inner_dir .. "/fan-out/items%3A0/item/notes.mag",
    "a materialized node's workspace follows its declared node path")
  assert_eq(read_all(inner_dir .. "/fan-out/worker/notes.mag"), "worker",
    "the sibling agent's file is untouched")
end

-- Folder names: readable for ordinary ids, and never shared by two names.
do
  local encode = mag_workspace.encode_segment
  local cases = {
    { "-run-", "-run-" }, { "review-stage", "review-stage" }, { "worker_2.llm", "worker_2.llm" },
    { "Worker", "%57orker" }, { "worker", "worker" },
    { "a/b", "a%2Fb" }, { "a%2Fb", "a%252%46b" }, { "a%2fb", "a%252fb" }, { "items:0", "items%3A0" },
    { ".", "%2E" }, { "..", "%2E." }, { ".hidden", "%2Ehidden" }, { "a b", "a%20b" },
    { "é", "%C3%A9" }, { "e\204\129", "e%CC%81" }, { "nul\0byte", "nul%00byte" },
  }
  local seen = {}
  for _, case in ipairs(cases) do
    assert_eq(encode(case[1]), case[2], "segment encoding of " .. case[2])
    local run_dir = workspace_store.session_dir("s") .. "/runs/" .. case[2]
    assert_eq(workspace_store.run_dir("s", case[1]), run_dir, "each run id occupies one segment")
    assert_eq(workspace_store.node_workspace("s", case[1], { "a" }), run_dir .. "/a")
    local folded = case[2]:lower()
    assert_eq(seen[folded], nil, "no two names share a folder, even ignoring case")
    seen[folded] = case[1]
  end
  assert_eq(select(1, encode("")), nil, "an empty name is rejected")
  assert_eq(select(1, encode(42)), nil, "a non-string name is rejected")
  assert_eq(#encode(string.rep("a", 255)), 255, "a name that fits one directory entry is kept")
  local long, long_error = encode(string.rep("a", 256))
  assert_eq(long, nil, "an over-long name is rejected rather than truncated")
  assert_true(long_error:find("too long", 1, true) ~= nil)
  assert_eq(select(1, encode(string.rep("A", 100))), nil,
    "the limit applies to the encoded directory name")

  assert_eq(select(1, workspace_store.node_workspace("s", "", { "a" })), nil,
    "an empty run id is rejected")

  local nested = assert(workspace_store.node_workspace("s", "mag-run-x", { "a", "b" }))
  local slashed = assert(workspace_store.node_workspace("s", "mag-run-x", { "a/b" }))
  assert_true(nested ~= slashed, "a nested path and a name containing a slash stay apart")
  assert_true(nested:match("/s/mag/runs/mag%-run%-x/a/b$") ~= nil)
  assert_eq(select(1, workspace_store.node_workspace("s", "mag-run-x", {})), nil,
    "a workspace needs a node path")
  assert_eq(select(1, workspace_store.node_workspace("s", "mag-run-x", { "a", "" })), nil,
    "an empty node name is rejected")
end


do
  local workspace = workspace_store
  local tool_lib = require("libs.tool")
  local approval = require("nefor.tool_approval")

  -- The capability meanings the example agent wires in, with a stand-in classifier.
  local function fake_classify(policy, command)
    if command:find("rm ", 1, true) or command:find("'rm'", 1, true) then
      return "denied", "forbidden by the command classifier"
    end
    if command:find("ls", 1, true) or command:find("cat", 1, true) then return "safe" end
    if policy == "ReadOnly" then return "unsure", "not shown to be read-only" end
    return "unsure", "not shown to be safe"
  end
  local quote_argv = require("nefor.shell").quote_argv
  local reviews = require("libs.git-worktree").review {
    decide_create = { "unsure", "it creates a Git worktree and a branch" },
    decide_open = "safe",
  }
  reviews["shell.script"] = function(policy, args) return fake_classify(policy, args.script) end
  reviews["process.exec"] = function(policy, args) return fake_classify(policy, quote_argv(args.argv)) end
  local function decide_capability(operation, policy, args) return reviews[operation](policy, args) end

  local TIMEOUT = { present = false, milliseconds = 0 }
  local function script(id, text)
    return { id = id, factory = "shell-script", params = { script = text, cwd = ".", timeout = TIMEOUT } }
  end
  local function exec(id, argv)
    return { id = id, factory = "process-exec", params = { argv = argv, cwd = ".", timeout = TIMEOUT } }
  end
  local function agent(id, policy)
    return { id = id .. ".run-tool", factory = "run-tool",
      params = { tools = { "read_file" }, tool_approval_policy = { constructor = policy } } }
  end
  local function program(actors, operations)
    local modification = read_only_modification()
    for _, actor in ipairs(actors) do modification.actors[#modification.actors + 1] = actor end
    local envelope = envelope_from_modification(modification)
    envelope.program.operations = operations or {}
    return envelope
  end
  -- One dynamic-workflow operation whose template holds `actors`.
  local function operation(id, actors)
    local template_actors = {}
    for index, actor in ipairs(actors) do
      template_actors[index] = {
        slot = actor.id, id = "ref:" .. actor.id, factory = "nefor.factory." .. actor.factory,
        type_arguments = {}, params = { ["$mag"] = "packed-value", value = actor.params },
        input = {}, outputs = {}, parameter_bindings = actor.parameter_bindings or {},
      }
    end
    return { id = id, on = {}, captures = {}, expressions = {},
      template = { actors = template_actors, routes = {}, messages = {} } }
  end

  local APPROVAL_FACTORIES = { "adapter", "llm", "run-tool", "stub", "tool-result",
    "shell-script", "process-exec", "worktree-create", "worktree-open" }
  local sequence = 0
  -- Apply `artifact` as a caller with `policy`; returns the gate's view.
  local function apply(artifact, policy, options)
    options = options or {}
    sequence = sequence + 1
    local id = "approval-" .. sequence
    local file = "approval-" .. sequence .. ".mag"
    local creator = options.invocation
      or invocation(sessions.current_id(), "lead", "r-approval/cap-" .. sequence)
    creator.creator_policy = policy
    gate.verdict = options.verdict
    _test.calls_clear()
    feed("tool-gate", {
      kind = "lead-workflow.tool.invoke", id = id, name = "mag-apply",
      args = { file = file, content = options.content or READ_ONLY_MAG },
      approval_policy = policy, caller_id = creator.capability_id, from = creator.actor_id,
      invocation = creator,
    })
    local load = find_call(decode_calls(), function(c) return c.body.kind == "mag.load" and c.target == "mag" end)
    assert_true(load ~= nil, "the decision compiles the workflow: " .. json.encode(decode_calls()))
    local executed_before_decision = find_call(decode_calls(), function(c) return c.body.kind == "mag.execute" end)
    assert_true(executed_before_decision == nil, "nothing is executed before the decision")
    feed("mag", {
      kind = "mag.loaded", in_reply_to = load.body.id, hash = "sha256:approval-" .. sequence,
      factories = options.factories or APPROVAL_FACTORIES,
      factory_contracts = factory_contracts(options.factories or APPROVAL_FACTORIES),
      factory_approvals = options.factory_approvals or FACTORY_APPROVALS,
      artifact = artifact,
    })
    gate.verdict = nil
    local calls = decode_calls()
    return {
      id = id, file = file,
      prepared = gate.answers[id],
      loads = find_calls(calls, function(c) return c.body.kind == "mag.load" end),
      execute = find_call(calls, function(c) return c.body.kind == "mag.execute" end),
      result = find_call(calls, function(c) return c.body.kind == "tool.result" and c.body.id == id end),
    }
  end

  local function configured()
    fresh()
    gate.prepared, gate.answers = {}, {}
    configure { decide_capability = decide_capability }
  end

  -- The fold visits every node the kernel would spawn: initial actors in
  -- order, then the actors of every operation template.
  do
    local artifact = program({ script("list", "ls") },
      { operation("each", { script("per-item", "ls"), exec("per-exec", { "ls" }) }), operation("other", { script("again", "ls") }) })
    local decoded = assert(mag_workspace.decode_artifact(artifact))
    local visited = mag_workspace.fold_nodes(decoded, {}, function(seen, node)
      seen[#seen + 1] = node.kind .. ":" .. tostring(node.actor.slot or node.actor.id)
      return seen
    end)
    assert_eq(table.concat(visited, " "),
      "initial:worker.entry initial:worker.llm initial:list template:per-item template:per-exec template:again",
      "fold_nodes visits initial and template nodes in order")
    assert_eq(mag_workspace.fold_nodes(decoded, 0, function(count) return count + 1 end), 6,
      "fold_nodes returns the final accumulator")
    assert_eq(#mag_workspace.actor_inventory(decoded), 6, "the actor inventory is the same walk")
    assert_eq(mag_workspace.actor_inventory(decoded)[4].operation.id, "each",
      "a template node carries its operation")
  end

  -- A ReadOnly caller whose workflow only reads: approved, and the artifact
  -- the decision saw is the one that runs.
  do
    configured()
    local artifact = program({ script("list", "ls -la"), exec("show", { "cat", "README.md" }), agent("reader", "ReadOnly") },
      { operation("each", { script("per-item", "ls src") }) })
    local outcome = apply(artifact, "ReadOnly")
    assert_eq(outcome.prepared.decision, "safe", "a read-only workflow is safe for a ReadOnly caller")
    assert_eq(outcome.prepared.reason, nil, "a safe workflow needs no reason")
    assert_true(outcome.execute ~= nil, "the approved workflow runs: " .. json.encode(outcome.result and outcome.result.body or {}))
    assert_eq(#outcome.loads, 1, "execute runs the assessed artifact without compiling again")
    assert_eq(json.encode(outcome.execute.body.artifact.program.initial.actors[3].params.value.script),
      '"ls -la"', "what runs is what was assessed")
    assert_eq(outcome.execute.body.invocation_kind, "apply", "the run is an apply")
  end

  -- One denied script: rejected, nothing runs, and every offender is listed.
  do
    configured()
    local artifact = program({
      script("list", "ls"), script("wipe", "rm -rf build"), script("build", "make all"),
      exec("exec-wipe", { "rm", "-rf", "it's here" }),
    }, { operation("each", { script("per-item", "make item") }) })
    local outcome = apply(artifact, "ReadOnly", { verdict = function() return false end })
    assert_eq(outcome.prepared.decision, "denied", "a denied node denies the workflow")
    assert_eq(outcome.prepared.reason, table.concat({
      "the workflow declares 4 nodes not shown to be allowed under the ReadOnly approval policy:",
      "- node `wipe` (shell script) `rm -rf build`: forbidden by the command classifier",
      "- node `build` (shell script) `make all`: not shown to be read-only",
      "- node `exec-wipe` (process) `'rm' '-rf' 'it'\\''s here'`: forbidden by the command classifier",
      "- node `per-item (template of each)` (shell script) `make item`: not shown to be read-only",
    }, "\n"), "the reason lists every offending node with its kind, its command or policy, and why")
    assert_true(outcome.execute == nil, "a refused workflow runs nothing")
    assert_true(outcome.result == nil, "the tool itself does not answer a refused call; the gate does")
    -- prepare wrote the file before the decision, and it stays.
    local path = workspace.lead_workspace(sessions.current_id()) .. "/" .. outcome.file
    assert_true(nefor.fs.exists(path), "the file written by prepare stays after the denial")
    -- The refused call is gone: a later invoke under its id runs nothing.
    _test.calls_clear()
    lw.receive_msg(make_entry("tool-gate", { kind = "lead-workflow.tool.invoke", id = outcome.id,
      name = "mag-apply", args = { file = outcome.file } }))
    local late = find_call(decode_calls(), function(c) return c.body.kind == "tool.result" and c.body.id == outcome.id end)
    assert_eq(late.body.error, "mag-apply: this call was not approved by the tool gate",
      "mag-apply executes only a call the gate decided")
    assert_true(find_call(decode_calls(), function(c) return c.body.kind == "mag.execute" end) == nil,
      "and still runs nothing")
  end

  -- The creator ceiling is checked before any capability judge or gate verdict.
  -- No mode (including an unconditional approval) may widen it.
  do
    configured()
    local judged = 0
    configure { decide_capability = function(...)
      judged = judged + 1
      return decide_capability(...)
    end }
    local bound = agent("bound", "ReadOnly")
    bound.parameter_bindings = { { path = { "tool_approval_policy" }, value = "item" } }
    local outcome = apply(program({ script("list", "ls"), agent("writer", "Default") },
      { operation("each", { agent("template-writer", "Default"), bound }) }), "ReadOnly")
    assert_eq(judged, 0, "permission failure stops before any judge")
    assert_eq(outcome.prepared, nil, "a wider agent never reaches the gate verdict")
    assert_eq(outcome.execute, nil, "the approving gate cannot run a wider workflow")
    local err = assert(outcome.result).body.error
    for _, detail in ipairs({ "creator's approval ceiling", "node `writer.run-tool`",
        "node `template-writer.run-tool (template of each)`", "requires Default",
        "node `bound.run-tool (template of each)`", "bound at run time" }) do
      assert_true(err:find(detail, 1, true), "ceiling error identifies " .. detail)
    end

    configured()
    configure { decide_capability = function() error("agent judges are noops") end }
    local allowed = apply(program({ agent("a", "ReadOnly"), agent("b", "Default") }), "Default")
    assert_eq(allowed.prepared.decision, "safe", "a Default caller may run ReadOnly and Default agents")
    assert_true(allowed.execute ~= nil, "noop judges do not prevent valid dispatch")
  end

  -- A nested apply from a ReadOnly agent inside another workflow reaches the
  -- same decision with that agent's policy, and every step of the call uses
  -- that node's own workspace: prepare writes the file there, the decision
  -- compiles that file, a refused workflow leaves it there, and no other
  -- node can see it.
  do
    configured()
    local session_dir = workspace.session_dir(sessions.current_id())
    local inventory = agent_actors("reader")
    for _, actor in ipairs(agent_actors("other")) do inventory[#inventory + 1] = actor end
    local nodes = agent_nodes({}, "reader")
    for _, node in ipairs(agent_nodes({}, "other")) do nodes[#nodes + 1] = node end
    register_node_run("mag-run-outer", inventory, nodes)
    local reader = node_call("mag-run-outer", "reader.run-tool").invocation
    local reader_dir = session_dir .. "/runs/mag-run-outer/reader"

    local refused = apply(program({ script("wipe", "rm -rf build") }), "ReadOnly",
      { invocation = reader, caller_id = reader.capability_id, content = "REFUSED SOURCE",
        verdict = function() return false end })
    assert_eq(refused.prepared.decision, "denied", "a nested ReadOnly apply is decided under ReadOnly")
    assert_true(refused.execute == nil, "the nested workflow does not run")
    assert_eq(#refused.loads, 1, "the decision compiled once")
    assert_eq(refused.loads[1].body.source_dir, reader_dir,
      "the decision compiles in the calling node's own workspace")
    assert_eq(refused.loads[1].body.entry, refused.file, "and compiles the file prepare wrote")
    assert_eq(read_all(reader_dir .. "/" .. refused.file), "REFUSED SOURCE",
      "prepare wrote into the calling node's own workspace, and the refused file stays there")
    assert_true(not nefor.fs.exists(workspace.lead_workspace(sessions.current_id()) .. "/" .. refused.file),
      "nothing was written into the lead's workspace")

    -- Another node of the same run does not see that file.
    _test.calls_clear()
    local other = node_call("mag-run-outer", "other.run-tool").invocation
    other.creator_policy = "ReadOnly"
    feed("tool-gate", { kind = "lead-workflow.tool.invoke", id = "other-apply", name = "mag-apply",
      args = { file = refused.file }, approval_policy = "ReadOnly",
      caller_id = other.capability_id, from = other.actor_id, invocation = other })
    local missing = find_call(decode_calls(), function(c)
      return c.body.kind == "tool.result" and c.body.id == "other-apply" end)
    assert_eq(missing.body.error, "mag-apply: source unavailable: " .. refused.file,
      "another node cannot apply a file from this node's workspace")
    assert_true(find_call(decode_calls(), function(c) return c.body.kind == "mag.load" end) == nil,
      "and nothing is compiled for it")

    -- An allowed nested workflow runs from the same workspace, as a run the
    -- agent dispatched.
    local reader_again = node_call("mag-run-outer", "reader.run-tool").invocation
    local allowed = apply(program({ script("list", "ls") }), "ReadOnly",
      { invocation = reader_again, caller_id = reader_again.capability_id })
    assert_eq(allowed.prepared.decision, "safe", "a nested read-only workflow is safe")
    assert_eq(allowed.loads[1].body.source_dir, reader_dir, "it compiles in the same node workspace")
    assert_true(allowed.execute ~= nil, "and runs")
    assert_eq(allowed.execute.body.principal, "subagent", "as a run the agent dispatched")

    -- A node of the nested run has its own workspace under the nested run.
    local nested_run_id = allowed.execute.body.run_id
    local nested_run = registry().open[nested_run_id]
    assert_true(nested_run ~= nil, "the nested run is registered")
    nested_run.logical_nodes = agent_nodes({}, "inner")
    nested_run.nodes = nested_run.nodes or {}
    local inner = invocation(sessions.current_id(), "subagent", "r-inner/cap-1", "inner.run-tool", nested_run_id)
    local deeper = apply(program({ script("list", "ls") }), "ReadOnly",
      { invocation = inner, caller_id = "r-inner/cap-1", verdict = function() return false end })
    assert_eq(deeper.loads[1].body.source_dir, session_dir .. "/runs/" .. nested_run_id .. "/inner",
      "a node inside the nested run uses the nested node's own workspace")
    assert_true(nefor.fs.exists(session_dir .. "/runs/" .. nested_run_id .. "/inner/" .. deeper.file),
      "and its file is written there")
  end

  -- A command bound to a run-time value cannot be classified: unsure, which
  -- the gate denies for ReadOnly and asks about or runs for Default.
  do
    configured()
    local bound = script("per-item", "placeholder")
    bound.parameter_bindings = { { path = { "script" }, value = "item" } }
    local bound_cwd = script("in-dir", "ls")
    bound_cwd.parameter_bindings = { { path = { "cwd" }, value = "item" } }
    local artifact = program({ script("list", "ls") }, { operation("each", { bound, bound_cwd }) })
    for _, policy in ipairs({ "ReadOnly", "Default" }) do
      local outcome = apply(artifact, policy, { verdict = function() return false end })
      assert_eq(outcome.prepared.decision, "unsure", "a run-time command is unsure under " .. policy)
      assert_eq(outcome.prepared.reason,
        "the workflow declares 1 node not shown to be allowed under the " .. policy .. " approval policy:\n"
        .. "- node `per-item (template of each)` (shell script) `placeholder`: its command is bound to a value known only at run time",
        "only the bound command is listed; a bound working directory is not command text")
      assert_true(outcome.execute == nil, "nothing runs while the gate has not let it")
    end
  end

  -- A Default caller: unsure and denied nodes give the workflow's result; the
  -- gate's table turns it into ask / run / deny per mode. A call the gate
  -- lets run after asking runs the assessed artifact.
  do
    configured()
    local unsure = apply(program({ script("build", "make all"), script("list", "ls") }), "Default")
    assert_eq(unsure.prepared.decision, "unsure", "an unclassified command makes the workflow unsure")
    assert_eq(unsure.prepared.reason,
      "the workflow declares 1 node not shown to be allowed under the Default approval policy:\n"
      .. "- node `build` (shell script) `make all`: not shown to be safe", "the reason the user is shown")
    assert_true(unsure.execute ~= nil, "when the gate lets it run (asked and approved, or yolo) it runs")
    configured()
    -- Place a two-, three- or four-byte character across the 200-byte detail limit.
    for _, character in ipairs({ "я", "界", "🙂" }) do
      local prefix = "make " .. string.rep("a", 194)
      local command = prefix .. character .. " end"
      local outcome = apply(program({ script("build", command) }), "Default")
      assert_eq(outcome.prepared.decision, "unsure", "Unicode detail reaches the gate")
      assert_true(utf8.len(outcome.prepared.reason) ~= nil, "the reason the user is shown is UTF-8")
      assert_true(outcome.prepared.reason:find("`" .. prefix .. "…`", 1, true) ~= nil,
        "the detail is clipped at the character boundary")
      assert_true(outcome.execute ~= nil, "approval still submits the unmodified artifact")
      configured()
    end
    -- The person can approve with other arguments. What was judged still runs, under its own name.
    configured()
    local creator = invocation(sessions.current_id(), "lead")
    local request = { kind = "lead-workflow.tool.prepare", id = "other-args", name = "mag-apply",
      args = { file = "judged.mag", content = READ_ONLY_MAG }, approval_policy = "Default",
      caller_id = creator.capability_id, from = creator.actor_id, invocation = creator }
    lw.receive_msg(make_entry("tool-gate", request))
    feed_loaded(read_only_modification())
    request.kind, request.args = "lead-workflow.tool.invoke", { file = "other.mag", content = "other" }
    lw.receive_msg(make_entry("tool-gate", request))
    local started = find_call(decode_calls(), function(c) return c.body.kind == "mag.execute" end).body
    assert_eq(started.invocation_label, "judged.mag")
    assert_eq(started.run_name, "judged")
    configured()
    local denied = apply(program({ script("build", "make all"), script("wipe", "rm -rf /") }), "Default",
      { verdict = function() return false end })
    assert_eq(denied.prepared.decision, "denied", "denied dominates unsure")
    assert_true(denied.prepared.reason:find("`make all`: not shown to be safe", 1, true) ~= nil
      and denied.prepared.reason:find("`rm -rf /`: forbidden by the command classifier", 1, true) ~= nil,
      "both nodes are listed")
    assert_true(denied.execute == nil, "refused in safe and auto mode: nothing runs")
    configured()
    assert_true(apply(program({ script("wipe", "rm -rf /") }), "Default").execute ~= nil,
      "in yolo the gate runs a Default caller's denied workflow")
  end

  -- Other capability nodes share their tool's meaning; an unknown kind of
  -- node is never approved by omission.
  do
    configured()
    local create = { id = "wt", factory = "worktree-create",
      params = { repository = "/r", path = "/r/.worktrees/x", branch = "b", base = "main" } }
    local open = { id = "wt-open", factory = "worktree-open",
      params = { repository = "/r", path = "/r/.worktrees/x", branch = "b" } }
    local read_only = apply(program({ create, open }), "ReadOnly", { verdict = function() return false end })
    assert_eq(read_only.prepared, nil, "worktree creation exceeds the creator ceiling before a verdict")
    assert_eq(read_only.execute, nil, "no worktree workflow can run under ReadOnly")
    assert_true(read_only.result.body.error:find("node `wt`: it creates a Git worktree and a branch (requires Default)", 1, true))
    assert_true(not read_only.result.body.error:find("wt-open", 1, true), "opening an existing worktree fits ReadOnly")
    configured()
    local default = apply(program({ create }), "Default", { verdict = function() return false end })
    assert_eq(default.prepared.decision, "unsure", "under Default the node means what the configuration chose for its tool")
    assert_eq(default.prepared.reason,
      "the workflow declares 1 node not shown to be allowed under the Default approval policy:\n"
      .. "- node `wt` (worktree creation) `/r/.worktrees/x`: it creates a Git worktree and a branch",
      "with the configured reason")
  end

  -- Nothing about a node is assumed. A kind of node the runtime did not
  -- describe, a capability no tool defines, an agent without a policy, a
  -- classifier that fails, a call without a policy: each ends the call with
  -- an error that names it, and nothing runs.
  do
    local function undecidable(artifact, policy, options, expected)
      configured()
      if options.configure then options.configure() end
      local outcome = apply(artifact, policy, options)
      assert_true(outcome.prepared == nil, "no decision is answered: " .. expected)
      assert_true(outcome.execute == nil, "nothing runs: " .. expected)
      assert_true(outcome.result and outcome.result.body.error:find(expected, 1, true),
        "expected " .. expected .. "; got " .. json.encode(outcome.result and outcome.result.body or {}))
    end
    local teleport_factories = { "adapter", "llm", "teleport" }
    undecidable(program({ { id = "x", factory = "teleport", params = {} } }), "Default",
      { factories = teleport_factories },
      "node `x`: the runtime did not advertise this factory's approval contract")
    undecidable(program({ { id = "odd.run-tool", factory = "run-tool", params = {} } }), "Default", {},
      "node `odd.run-tool`: invalid `tool_approval_policy`:")
    undecidable(program({ script("list", "ls"), script("other", "ls") }), "ReadOnly",
      { configure = function()
          configure { decide_capability = tool_lib.decision {
            tool_lib.source { name = "empty", tools = {}, emit = function() end } } }
        end },
      "mag-apply: the workflow could not be assessed:\n"
      .. "- node `list`: no tool `shell.script` defines what this capability means\n"
      .. "- node `other`: no tool `shell.script` defines what this capability means")
    undecidable(program({ script("list", "ls") }), "Default",
      { configure = function()
          configure { decide_capability = function()
            error("the command could not be classified: the classifier exited with the unknown status 70", 0)
          end }
        end },
      "mag-apply: the workflow could not be assessed:\n"
      .. "- node `list`: the command could not be classified: the classifier exited with the unknown status 70")
    local incomplete = {}
    for identity, declared in pairs(FACTORY_APPROVALS) do incomplete[identity] = declared end
    incomplete["nefor.factory.shell-script"] = {
      noun = "shell script", permission = { kind = "noop" }, cancel = { kind = "noop" },
      judge = { kind = "capability", tool = "shell.script", arguments = { "script" },
        shown = "script", runtime_bound = {} },
    }
    local bound = script("per-item", "placeholder")
    bound.parameter_bindings = { { path = { "script" }, value = "item" } }
    undecidable(program({}, { operation("each", { bound }) }), "Default", { factory_approvals = incomplete },
      "node `per-item (template of each)`: judge.arguments must list distinct declared parameters with runtime_bound meanings")
  end

  -- Only the call of an agent, as MAG stamped it and the gate passed it on,
  -- starts a workflow. Another call is told so, or ignored if it isn't the gate's.
  do
    local cases = {
      { "missing-invocation", function(body)
        body.invocation = nil
        body.approval_policy = "Default"
      end },
      { "missing-creator-policy", function(body) body.invocation.creator_policy = nil end },
      { "invalid-creator-policy", function(body) body.invocation.creator_policy = "Unknown" end },
      { "missing-forwarded-policy", function(body) body.approval_policy = nil end },
      { "forged-policy", function(body) body.approval_policy = "Default" end },
      { "forged-caller-id", function(body) body.caller_id = "other/cap-1" end },
      { "forged-actor", function(body) body.from = "other.run-tool" end },
      { "kernel-forged-sender", function() end, "tool-gate", "untrusted" },
    }
    for _, case in ipairs(cases) do
      configured()
      local label, alter, origin, sender = table.unpack(case)
      local creator = invocation(sessions.current_id(), "lead")
      creator.creator_policy = "ReadOnly"
      local file = label .. ".mag"
      local request = { kind = "lead-workflow.tool.prepare", id = label, name = "mag-apply",
        args = { file = file, content = READ_ONLY_MAG }, approval_policy = "ReadOnly",
        caller_id = creator.capability_id, from = creator.actor_id, invocation = creator }
      alter(request)
      lw.receive_msg(make_entry(origin or "tool-gate", request, sender))
      assert_eq(find_call(decode_calls(), function(c)
        return c.body.kind == "mag.load" or c.body.kind == "mag.build"
          or c.body.kind == "tool.prepared" or c.body.kind == "mag.execute"
      end), nil, label .. " never reaches compilation, verdict or dispatch")
      assert_true(not nefor.fs.exists(workspace.lead_workspace(sessions.current_id()) .. "/" .. file),
        label .. " cannot write in the lead workspace")
      if origin == nil then
        assert_true(tool_result(label) and tool_result(label).body.error, label .. " returns a tool error")
      else
        assert_eq(tool_result(label), nil, label .. " is ignored rather than admitted as a gate request")
      end
    end

    configured()
    feed("tool-gate", { kind = "lead-workflow.tool.invoke", id = "config-apply", name = "mag-apply",
      approval_policy = "Default", args = { file = "config.mag", content = READ_ONLY_MAG } })
    assert_eq(tool_result("config-apply").body.error,
      "mag-apply: only an agent can start a workflow, and this call has no `invocation` that names one",
      "an actor of the config that calls it learns why it can't")
  end

  -- A compile failure ends the call with the compiler's message: there is
  -- nothing to decide and nothing runs.
  do
    configured()
    _test.calls_clear()
    local creator = invocation(sessions.current_id(), "lead")
    creator.creator_policy = "ReadOnly"
    feed("tool-gate", { kind = "lead-workflow.tool.invoke", id = "approval-compile-error", name = "mag-apply",
      args = { file = "broken.mag", content = "nonsense" }, approval_policy = "ReadOnly",
      caller_id = creator.capability_id, from = creator.actor_id, invocation = creator })
    local load = find_call(decode_calls(), function(c) return c.body.kind == "mag.load" end)
    feed("mag", { kind = "mag.error", in_reply_to = load.body.id, message = "parse error at 1:1" })
    local result = find_call(decode_calls(), function(c)
      return c.body.kind == "tool.result" and c.body.id == "approval-compile-error" end)
    assert_eq(result.body.error, "compilation failed:\nparse error at 1:1", "the model gets the compiler's message")
    assert_true(find_call(decode_calls(), function(c) return c.body.kind == "tool.prepared" end) == nil,
      "no decision is answered for a workflow that does not compile")
    assert_true(find_call(decode_calls(), function(c) return c.body.kind == "mag.execute" end) == nil, "nothing runs")
  end

  -- The tool describes what ReadOnly permits and rejects.
  do
    local advertised
    for _, spec in ipairs(lw.source.advertisement("tool-gate").tools) do
      if spec.name == "mag-apply" then advertised = spec end
    end
    assert_eq(advertised.policy_descriptions.ReadOnly,
      "Your approval policy is ReadOnly: shell/script and process nodes whose commands are classified as read-only are permitted; command execution is not prohibited. "
      .. "Commands not established as read-only, or agents with a wider approval policy than yours, are rejected.",
      "mag-apply tells a ReadOnly agent that classified commands are permitted")
    assert_eq(advertised.policy_descriptions.Default, nil, "and adds nothing for a Default agent")
    assert_true(approval.is_policy("ReadOnly"), "vocabulary loaded")
  end
  fresh()
  gate.prepared, gate.answers = {}, {}
end

-- The results of a worker's workflows go to that worker, in the order they come,
-- and never to the lead.
do
  fresh()
  local parent = register_run {}.run_id
  local children = {}
  for i = 1, 2 do children[i] = register_run { by = { run_id = parent, call_id = "call-" .. i } }.run_id end
  _test.calls_clear()
  for _, i in ipairs({ 2, 1 }) do
    local terminal = { kind = "mag.run_result", run_id = children[i], status = "completed", result = { text = "child-" .. i } }
    feed("mag", terminal); feed("mag", terminal)
  end
  local replies = find_calls(decode_calls(), function(c) return c.body.kind == "mag.deferred_reply" end)
  assert_eq(#replies, 2, "each nested terminal is delivered once")
  for index, i in ipairs({ 2, 1 }) do
    assert_eq(replies[index].body.id, "call-" .. i, "each result answers the call that started its workflow")
    assert_eq(replies[index].body.value.text, "child-" .. i)
  end
  assert_eq(#find_calls(decode_calls(), function(c)
    return c.body.kind == protocol.workflow_ended.kind and c.body.for_lead
  end), 0, "neither sibling may spill into root context")
  assert_eq(find_call(decode_calls(), function(c) return c.body.kind == "chat.error.append" end), nil,
    "accepted owner deliveries do not show errors")
  local rejection = { kind = "mag.deferred_reply_received", id = "call-2", accepted = false }
  feed("mag", rejection)
  feed("mag", rejection)
  assert_eq(#find_calls(decode_calls(), function(c) return c.body.kind == "chat.error.append" end), 1,
    "only the rejected delivery produces a notice, even if its rejection is repeated")
end

-- A crash leaves a dispatched run with no terminal result in the journal.
-- Resuming imports it as history only: the fresh MAG kernel never ran it and
-- the live registry never holds it.
do
  fresh()
  local session_id, run_id = sessions.current_id(), "mag-run-crashed"
  local function seeded(from, body, target)
    lw.receive_msg({ origin = "step", target = target, historical = true,
      payload = json.encode({ type = "event", from = from, body = body }) })
  end
  seeded("sessions", { kind = "sessions.session_start", session_id = session_id, producer_id = "crashed" })
  seeded("lead-workflow", { kind = "mag.execute", id = run_id, run_id = run_id, run_name = "crashed",
    principal = "subagent", session_id = session_id }, "mag")
  seeded("mag", { kind = "mag.run_started", run_id = run_id, run_name = "crashed", principal = "subagent",
    session_id = session_id, scope = "scope-crashed", observation_seq = 1 })
  seeded("mag", { kind = "mag.actor_busy", run_id = run_id, observation_seq = 2, id = "hold" })
  for _, kind in ipairs({ "session_start", "resume_done" }) do
    lw.receive_msg(make_entry("sessions", { kind = "sessions." .. kind, session_id = session_id,
      producer_id = "resumed", from_resume = true, from_import = true, resume_id = "resume-crashed" }))
  end
  _test.calls_clear()

  invoke_tool("background-crashed", "mag-status", { run_id = run_id })
  local result = assert(tool_result("background-crashed"), "status answers without a terminal result")
  assert_eq(result.body.output.status, "run_unknown")
  assert_eq(registry():get(run_id), nil, "history does not enter the live registry")
  assert_eq(find_call(decode_calls(), function(c) return c.target == "mag" end), nil,
    "the old run is not sent to the fresh kernel")
end

-- What a reopened session knows of the workflows that ended before, read from
-- its saved rows alone.
do
  local history = require("libs.lead-workflow.terminal-history").new(2)
  local function row(from, kind, body)
    body.kind = kind
    history.read(from, body)
  end
  local function dispatch(id, from, run_name)
    row(from or "lead-workflow", "mag.execute", { run_id = id, run_name = run_name or id })
  end
  local function declare(id, nodes, from) row(from or "mag", "mag.nodes_declared", { run_id = id, nodes = nodes }) end
  local function spawn(id, actor) row("mag", "mag.actor_spawned", { run_id = id, id = actor }) end
  local function terminal(id, status, from)
    row(from or "mag", "mag.run_result", { run_id = id, status = status, result = "private", error = "private" })
  end

  local shown = {}
  local give_up = assert(history.when_ready(function() shown[#shown + 1] = "given up" end))
  give_up()
  assert(history.when_ready(function(saved) shown[#shown + 1] = saved end))

  local first, second = "mag-run-first", "mag-run-second"
  local stranger = { { path = { "stranger" }, members = {} } }
  dispatch(first)
  declare(first, stranger, "another-actor")
  declare(first, { { path = { "authored" }, members = {} } })
  declare(first, { { path = { "authored", "child" }, members = { "actor-a", "actor-b" } } })
  spawn(first, "actor-a")
  spawn(first, "actor-b")
  row("mag", "mag.actor_killed", { run_id = first, id = "actor-a", reason = "modification" })
  row("mag", "mag.actor_killed", { run_id = first, id = "actor-b", reason = "run_complete" })
  dispatch(second)
  spawn(second, "undeclared") -- no path is made up from an actor's id
  dispatch("mag-run-third")
  dispatch("mag-run-lead", "agentic-loop")
  terminal("mag-run-lead", "completed")
  dispatch("mag-run-unfinished")
  terminal("mag-run-third", "killed")
  terminal(second, "failed", "another-actor")
  terminal(second, "failed")
  terminal(first, "completed")
  terminal(first, "killed")

  local rows = history.recent(0)
  assert_eq(#rows, 2, "only as many workflows as are kept, and none without an end")
  assert_eq(rows[1].run_id, first, "in the order they started")
  assert_eq(rows[1].terminal_status, "completed", "a workflow ends once")
  assert_eq(rows[2].run_id, second, "the first to have ended is the first to go")
  assert_eq(rows[2].status, "failed")
  assert_eq(#rows[2].logical_nodes, 0, "without a declared tree there is none to show")
  local nodes = rows[1].logical_nodes
  assert_eq(#nodes, 2)
  assert_eq(table.concat(nodes[2].path, "/"), "authored/child")
  assert_eq(nodes[2].status, "killed", "a node stopped halfway stays stopped")
  assert_eq(nodes[2].display_count, 2, "a leaf counts its actors")
  assert_eq(nodes[1].display_count, 1, "a node with children counts those")
  assert_eq(nodes[2].members, nil)
  assert_eq(rows[1].result, nil)
  assert_eq(history.recent(1)[1].run_id, first, "newer workflows take the places of the oldest")
  assert_eq(#history.recent(1), 1)
  assert_eq(#history.recent(2), 0)

  assert_eq(#shown, 0, "nothing is shown before all rows are read")
  history.rows_ended()
  assert_eq(#shown, 1, "whoever still waits is told once")
  assert_eq(#shown[1], 2)
  assert_eq(history.when_ready(function(saved) shown[#shown + 1] = saved end), nil,
    "asked later, it answers at once")
  assert_eq(#shown[2], 2)
end
