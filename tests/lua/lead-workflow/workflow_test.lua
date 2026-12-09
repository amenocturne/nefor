-- examples/nefor-agent/lead_workflow_test.lua — unit tests for the lead-workflow
-- actor. Driven from
-- `crates/nefor/tests/example_lead_workflow_test.rs`. Mirrors the
-- harness pattern in `example_agentic_workflow_test.rs`.

-- Load Lua files from this checkout; keep the explicit mock preload below.
package.path = _repo_root .. "/lua/?.lua;" .. _repo_root .. "/lua/?/init.lua;"
  .. _repo_root .. "/examples/nefor-agent/?.lua;" .. _repo_root .. "/examples/nefor-agent/?/init.lua"
package.searchers = { package.searchers[1], package.searchers[2] }

local workflow_factory = require("libs.lead-workflow")
local json = nefor.json
local lw
local sessions_root = nefor.fs.data_root() .. "/sessions"
local sessions = assert(require("libs.sessions").new({ root = sessions_root }, true))
local agentic_loop = assert(require("libs.agentic-loop").new({
  current_session_id = sessions.current_id,
  sessions_root = sessions_root,
  cancel_workflow_request = function(id, err) return lw.cancel_request(id, err) end,
  provider = "ollama", model = "relay-test", tool_gate = "tool-gate",
  login_message = "Sign in to the configured provider before retrying.",
  lead_program = { source_dir = NEFOR_CONFIG_DIR or ".", entry = "agentic-loop/lead.mag" },
}, true))
local mag_workspace = require("libs.mag-workspace")
local workspace_store = mag_workspace.new { sessions_root = sessions_root }
local relay_completion = agentic_loop.relay_run_completion
local loop_port = setmetatable({
  relay_run_completion = function(...) return relay_completion(...) end,
}, { __index = agentic_loop })
local function workflow_options(extra)
  local options = {
    tool_gate = "tool-gate",
    sessions_root = sessions_root,
    current_session_id = sessions.current_id,
    agentic_loop = loop_port,
    resolve_model_snapshot = function() error("test must set a model snapshot") end,
    decide_capability = function(name) return nil, "no tool `" .. name .. "` defines what this capability means" end,
  }
  for key, value in pairs(extra or {}) do options[key] = value end
  return options
end
lw = assert(workflow_factory.new(workflow_options(), true))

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
  local first = assert(workflow_factory.new(workflow_options(), true))
  local second = assert(workflow_factory.new(workflow_options(), true))
  assert_true(first._internals.run_registry ~= second._internals.run_registry)
  assert_true(first._internals.tool_source ~= second._internals.tool_source)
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

local function decode_calls()
  local out = {}
  for _, c in ipairs(_test.calls()) do
    local ok, decoded = pcall(json.decode, c.payload)
    if ok and type(decoded) == "table" and type(decoded.body) == "table" then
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

-- What each kind of node means for approval, taken from the kernel
-- factories' own declarations, as the MAG runtime publishes them with every
-- `mag.hello` and `mag.loaded`.
package.path = _repo_root .. "/plugins/mag/lua/mag-kernel/?.lua;" .. package.path
local FACTORY_APPROVALS = {}
do
  local process = require("factories.process")
  local declarations = { process.script.declaration, process.exec.declaration }
  for _, name in ipairs({ "adapter", "llm", "structured-output", "run-tool", "sink", "source", "stub",
      "tool-result", "worktree-create", "worktree-open", "retry-gate",
      "dynamic-each", "dynamic-index", "dynamic-output", "dynamic-all" }) do
    declarations[#declarations + 1] = require("factories." .. name).declaration
  end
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
  end
  gate_settle()
end

local selected_model_snapshot
local model_snapshot_resolutions

local function fresh()
  lw._internals.reset()
  selected_model_snapshot = { compaction_policy = { kind = "Disabled" }, provider = "snapshot-provider", model = "snapshot-model" }
  model_snapshot_resolutions = 0
  lw._internals.configure({
    resolve_model_snapshot = function()
      model_snapshot_resolutions = model_snapshot_resolutions + 1
      return selected_model_snapshot
    end,
  })
  lw._internals.set_grace_scheduler(function(_, callback)
    callback()
    return function() end
  end)
  lw._internals.set_termination_scheduler(function(_, _)
    return function() end
  end)
  agentic_loop._internals.reset()
  agentic_loop._internals.configure {
    resolve_model_snapshot = function()
      local profile = { provider = "ollama", model = "relay-test", compaction_policy = { kind = "Disabled" } }
      return { provider = profile.provider, model = profile.model, compaction_policy = profile.compaction_policy,
        profiles = { current = profile } }
    end,
  }
  sessions._internals.reset_state()
  sessions.init()
  _test.set_plugins({ "mag", "tool-gate", "nefor-tui" })
  _test.calls_clear()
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
  local write_schema, preview_schema, apply_schema, await_schema, graph_status_schema
  for _, schema in ipairs(advertised.body.tools or {}) do
    assert_true(type(schema.display) == "table", schema.name .. " has display metadata")
    if schema.name == "mag-write-file" then write_schema = schema end
    if schema.name == "mag-preview" then preview_schema = schema end
    if schema.name == "mag-apply" then apply_schema = schema end
    if schema.name == "mag-await" then await_schema = schema end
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
  assert_true(await_schema ~= nil, "the mag-await schema is advertised")
  assert_true(graph_status_schema ~= nil, "the mag-status schema is advertised")
  assert_true(graph_status_schema.description:find("returns immediately", 1, true) ~= nil
      and graph_status_schema.description:find("doesn't wait for runs", 1, true) ~= nil,
    "mag-status is described as a current-state snapshot, not a wait")
  assert_eq(await_schema.display.compact.label, "await run", "mag-await has semantic display metadata")
  assert_eq(await_schema.display.compact.primary.select.path, "invocation_label",
    "mag-await prefers the registry-owned presentation label")
  assert_eq(await_schema.display.compact.primary.select.fallback.source, "args",
    "mag-await falls back to its stable raw handle")
  assert_eq(await_schema.display.compact.primary.select.fallback.path, "run_id",
    "mag-await raw fallback is the exact addressed handle")
  assert_true(await_schema.description:find("never returns", 1, true) ~= nil,
    "mag-await states that a never-ending run never returns")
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

local function table_size(values)
  local size = 0
  for _ in pairs(values) do size = size + 1 end
  return size
end

-- mag-status throttles repeated snapshots of the same target without
-- serializing inspection of distinct concurrent runs or the all-runs view.
do
  fresh()
  lw._internals.set_graph_status_now(function() return 100 end)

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
  lw._internals.set_graph_status_now(function() return 100 end)

  invoke_tool("status-all-first", "mag-status", {})
  invoke_tool("status-a-after-all", "mag-status", { run_id = "A" })
  assert_true(tool_result("status-all-first").body.output ~= nil,
    "all-runs status query is allowed")
  assert_true(tool_result("status-a-after-all").body.output ~= nil,
    "per-run query is independent of all-runs query")

  fresh()
  lw._internals.set_graph_status_now(function() return 100 end)
  invoke_tool("status-a-before-all", "mag-status", { run_id = "A" })
  invoke_tool("status-all-after-a", "mag-status", {})
  assert_true(tool_result("status-a-before-all").body.output ~= nil,
    "per-run status query is allowed")
  assert_true(tool_result("status-all-after-a").body.output ~= nil,
    "all-runs query is independent of per-run query")
end

do
  fresh()
  local now = 100
  lw._internals.set_graph_status_now(function() return now end)
  invoke_tool("status-expiry-first", "mag-status", { run_id = "expired-run" })
  now = 159
  invoke_tool("status-expiry-blocked", "mag-status", { run_id = "expired-run" })
  now = 160
  invoke_tool("status-expiry-allowed", "mag-status", { run_id = "expired-run" })
  assert_true(tool_result("status-expiry-blocked").body.error ~= nil,
    "same target remains blocked before 60 seconds")
  assert_true(tool_result("status-expiry-allowed").body.output ~= nil,
    "same target is allowed at cooldown expiry")
end

do
  fresh()
  lw._internals.set_graph_status_now(function() return 100 end)
  local registry = lw._internals.run_registry
  local alpha = registry:register({
    run_id = "mag-run-status-alpha",
    run_name = "alpha",
    session_id = sessions.current_id(),
    terminal = "worker",
  })
  alpha.invocation_label = "Inspect alpha"
  local beta = registry:register({
    run_id = "mag-run-status-beta",
    run_name = "beta",
    session_id = sessions.current_id(),
    terminal = "worker",
  })
  beta.invocation_label = "Inspect beta"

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
  lw._internals.set_graph_status_now(function() return 100 end)
  local completed = lw._internals.run_registry:register({
    run_id = "mag-run-completed-A",
    run_name = "completed A",
    session_id = sessions.current_id(),
    terminal = "worker",
  })
  lw._internals.run_registry:settle(completed.run_id,
    { status = "completed", result = { text = "done" } })

  invoke_tool("status-completed-first", "mag-status", { run_id = completed.run_id })
  invoke_tool("status-completed-repeat", "mag-status", { run_id = completed.run_id })
  assert_eq(tool_result("status-completed-first").body.output.run.status, "completed",
    "completed runs retain normal mag-status semantics")
  assert_true(tool_result("status-completed-repeat").body.error ~= nil,
    "completed run ids use the same target-key cooldown")
end

do
  fresh()
  local now = 100
  lw._internals.set_graph_status_now(function() return now end)
  local limit = lw._internals.graph_status_cooldown_limit
  invoke_tool("status-unknown-first", "mag-status", { run_id = "mag-run-missing" })
  invoke_tool("status-unknown-repeat", "mag-status", { run_id = "mag-run-missing" })
  assert_eq(tool_result("status-unknown-first").body.output.status, "await_run_unknown",
    "unknown run ids retain authority-aware mag-status semantics")
  assert_true(tool_result("status-unknown-repeat").body.error ~= nil,
    "unknown run ids use the same target-key cooldown")

  for index = 1, limit + 1 do
    invoke_tool("status-unknown-" .. index, "mag-status",
      { run_id = string.format("mag-run-unknown-%03d", index) })
    local result = tool_result("status-unknown-" .. index)
    assert_eq(result.body.output.status, "await_run_unknown",
      "unknown run ids retain authority-aware mag-status semantics")
  end
  assert_eq(table_size(lw._internals.state.graph_status_cooldowns), limit,
    "arbitrary unknown ids cannot grow cooldown state beyond its bound")
  assert_eq(lw._internals.state.graph_status_cooldowns["run:mag-run-unknown-001"], nil,
    "bounded cooldown state evicts the oldest target")
  assert_true(lw._internals.state.graph_status_cooldowns[
    "run:" .. string.format("mag-run-unknown-%03d", limit + 1)] ~= nil,
    "bounded cooldown state retains the newest target")

  now = 160
  lw._internals.set_graph_status_now(function() return now end)
  invoke_tool("status-after-prune", "mag-status", { run_id = "mag-run-after-prune" })
  assert_eq(table_size(lw._internals.state.graph_status_cooldowns), 1,
    "expired cooldown entries are pruned before a new target is recorded")
end

do
  fresh()
  lw._internals.set_graph_status_now(function() return 100 end)
  invoke_tool("status-before-reset", "mag-status", { run_id = "reset-run" })
  lw._internals.reset()
  lw._internals.set_graph_status_now(function() return 100 end)
  _test.calls_clear()
  invoke_tool("status-after-reset", "mag-status", { run_id = "reset-run" })
  assert_true(tool_result("status-after-reset").body.output ~= nil,
    "lead-workflow reset clears mag-status cooldown state")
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
      { title = "MAG in Five Minutes", path = mag_root .. "/book/01. core/00. MAG in Five Minutes.md" },
      { title = "Nefor MAG in Five Minutes", path = mag_root .. "/book/02. nefor/00. Nefor MAG in Five Minutes.md" },
    },
    book_path = mag_root .. "/book/README.md",
    module_roots = {
      { name = "nefor-mag", path = mag_root .. "/lib" },
      { name = "config", path = _repo_root .. "/examples/nefor-agent/mag/lib" },
    },
    public_modules = { _repo_root .. "/examples/nefor-agent/mag/lib/agents.mag" },
    trailing_sections = { "NESTED TRAILING CONTEXT" },
  }
  lw._internals.configure({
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
  assert_true(lw._internals.state.kernel_factories["nefor.factory.structured-output"] == true,
    "factory contracts from the plugin reply feed control-plane validation")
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
  assert_true(system:find(mag_root .. "/book/README.md", 1, true) ~= nil,
    "nested agents receive the resolved full-book path")
  assert_true(system:find("### Module `agents` — `", 1, true) ~= nil,
    "nested agents receive the configured public modules")
  local run = lw._internals.state.active_runs[exec.body.run_id]
  assert_eq(run.nodes["worker.llm"].reasoner, "nefor.factory.structured-output",
    "run metadata uses the artifact factory identity")
end

-- An agent without MAG tools gets only its authored system and the trailing
-- context; any one MAG tool brings the whole MAG context.
do
  fresh()
  local mag_root = _repo_root .. "/mag"
  local context = require("libs.mag-context").new {
    reasoner_intro = "# Reasoner mental model\n\nFixture introduction.",
    guides = { { title = "MAG in Five Minutes", path = mag_root .. "/book/01. core/00. MAG in Five Minutes.md" } },
    book_path = mag_root .. "/book/README.md",
    trailing_sections = { "NESTED TRAILING CONTEXT" },
  }
  lw._internals.configure({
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
  lw._internals.configure({ agent_system = "ambient template system" })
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
  local run = lw._internals.state.active_runs[exec.body.run_id]
  assert_eq(#run.nodes_order, 1, "template definitions are not registered as runtime nodes")
  assert_eq(run.nodes_order[1], "source", "initial concrete actor is registered by runtime id")

  feed("mag", { kind = "mag.actor_spawned", run_id = exec.body.run_id,
    id = "expand.worker.0", factory = "nefor.factory.llm" })
  feed("mag", { kind = "mag.actor_spawned", run_id = exec.body.run_id,
    id = "expand.worker.1", factory = "nefor.factory.llm" })
  assert_true(run.nodes["expand.worker.0"] ~= nil and run.nodes["expand.worker.1"] ~= nil,
    "separate materializations become distinct runtime nodes")
  assert_eq(#run.nodes_order, 3,
    "one definition produces only its concrete materialized instances in bookkeeping")

  lw._internals.set_graph_status_now(function() return 100 end)
  _test.calls_clear()
  invoke_tool("template-status", "mag-status", { run_id = exec.body.run_id })
  local nodes = tool_result("template-status").body.output.run.nodes
  assert_eq(#nodes, 3, "mag-status excludes the template definition")
  assert_eq(nodes[2].id, "expand.worker.0", "first materialization keeps its runtime identity")
  assert_eq(nodes[3].id, "expand.worker.1", "second materialization keeps its runtime identity")
end

-- ------------------------------------------------------------------
-- dependency module roots
-- ------------------------------------------------------------------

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
  lw._internals.configure({ dependency_module_roots = configured })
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
    lw._internals.configure({ resolve_model_snapshot = function() return case.value end })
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

-- Fresh mag apply: the load handshake — mag.load first, internal mag.execute only
-- after the mag.loaded reply validates the modification.
-- ------------------------------------------------------------------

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
  local run = lw._internals.state.active_runs[reply.body.output.run_id]
  assert_true(type(run) == "table", "active_runs contains the dispatched run_id")
  assert_eq(run.terminal, "result", "the intentional result boundary is terminal")
  _test.calls_clear()
  invoke_tool("firing-mag-status-actors", "mag-status", { run_id = reply.body.output.run_id })
  local status = find_call(decode_calls(), function(c)
    return c.body.kind == "tool.result" and c.body.id == "firing-mag-status-actors"
  end)
  assert_true(status ~= nil, "mag-status returns the active run")
  assert_eq(status.body.output.run.run_name, "auth-login-map",
    "mag-status includes the same readable run name")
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

-- ------------------------------------------------------------------
-- mag compile: mag.load through the plugin, preview rendered from the
-- mag.loaded modification. Compile never executes.
-- ------------------------------------------------------------------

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
  lw._internals.register_active_run("mag-run-live-apply", {}, "terminal", "dispatch-live",
    "live", sessions.current_id())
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
    return c.body.kind == "mag.load" and c.body.entry == "agentic-loop/lead.mag"
  end) ~= nil
end

-- ------------------------------------------------------------------
-- File-based MAG application completion grace. Tests drive the deadline
-- callback explicitly (no wall clock).
-- ------------------------------------------------------------------

local function controlled_grace()
  local timers = {}
  lw._internals.set_grace_scheduler(function(delay_ms, callback)
    assert_eq(delay_ms, lw._internals.sync_completion_grace_ms,
      "the named completion grace default is used")
    local timer = { callback = callback, canceled = false }
    timers[#timers + 1] = timer
    return function() timer.canceled = true end
  end)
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

-- Drive the real scheduler with a fake process that reports exit even after
-- kill, as nefor.process does. This avoids waiting for the real deadline.
local function mock_grace_process()
  local timers = {}
  local process = nefor.process
  lw._internals.set_grace_scheduler(nil)
  local function after(_, callback)
    local timer = { exit = callback, killed = false }
    timers[#timers + 1] = timer
    return function() timer.killed = true end
  end
  nefor.process = { after = after }
  return timers, function() nefor.process = process end
end

do
  fresh()
  local timers, restore_spawn = mock_grace_process()
  local run_id = start_file_run("grace-fast-success", "grace-fast-success.mag")
  restore_spawn()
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
  assert_true(timers[1].killed, "terminal settlement cancels the deadline timer")
  assert_eq(has_relayed_lead_turn(), false,
    "sync-delivered completion is not relayed as a second lead turn")
  _test.calls_clear()
  timers[1].exit(-1)
  assert_eq(tool_result("grace-fast-success"), nil,
    "the canceled timer exit does not emit another tool result")
  assert_eq(has_relayed_lead_turn(), false,
    "the canceled timer exit does not relay a lead turn")
end

do
  fresh()
  local timers = controlled_grace()
  local run_id = start_file_run("grace-fast-failure", "grace-fast-failure.mag")
  _test.calls_clear()
  feed("mag", { kind = "mag.run_result", run_id = run_id, status = "failed",
    error = "fast boom" })
  local result = tool_result("grace-fast-failure")
  assert_true(result.body.error:find("fast boom", 1, true) ~= nil,
    "failure before grace returns the canonical terminal failure")
  assert_eq(result.body.status, "failed", "terminal failure keeps failed status")
  assert_true(timers[1].canceled, "failed settlement cancels its deadline")
  assert_eq(find_call(decode_calls(), function(c)
    return c.body.kind == "chat.graph_result.append" and c.body.run_id == run_id
  end), nil, "sync mag-apply has no duplicate terminal result projection")
  assert_eq(has_relayed_lead_turn(), false,
    "sync-delivered failure is not relayed a second time")
end

do
  fresh()
  local timers, restore_spawn = mock_grace_process()
  local run_id = start_file_run("grace-timeout", "grace-timeout.mag")
  restore_spawn()
  _test.calls_clear()
  assert_eq(timers[1].killed, false, "the pending workflow keeps its deadline")
  timers[1].exit(0)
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
  timers[1].callback()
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
  assert_true(timers[2].canceled and not timers[1].canceled,
    "only the matching run's deadline is canceled")
  _test.calls_clear()
  timers[1].callback()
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
  assert_true(timers[1].canceled,
    "pre-start failure cancels the asynchronous acknowledgment deadline")
  assert_eq(lw._internals.state.active_runs[run_id], nil,
    "pre-start failure leaves no queued active registry entry")
  assert_eq(lw._internals.run_registry:get(run_id).phase, "terminal",
    "pre-start failure is retained as a registry admission outcome")
  assert_eq(find_call(decode_calls(), function(c)
    return c.body.kind == "mag.run_started" and c.body.run_id == run_id
  end), nil, "lead-workflow does not fabricate mag.run_started for a rejected run")
  _test.calls_clear()
  timers[1].callback()
  assert_eq(tool_result("grace-pre-start-failure"), nil,
    "a stale grace callback cannot emit status=executing after failure")
  invoke_tool("status-after-pre-start-failure", "mag-status", { run_id = run_id })
  local status = tool_result("status-after-pre-start-failure")
  assert_eq(status.body.output.run.status, "rejected",
    "mag-status reports admission rejection, never a queued ghost")
  local rejected = lw._internals.run_registry:get(run_id)
  assert_eq(rejected.canonical_body, nil, "no fabricated executor terminal")
  assert_eq(rejected.canonical.terminal, nil, "await does not invent a never-started run result")
end

-- ------------------------------------------------------------------
-- Run close: terminal mag.run_result closes the run, relays a fresh
-- model turn, and appends the visible run-result block.
-- ------------------------------------------------------------------

-- Drive the host-side startup handshake, then inspect the actual Begin packet.
local function relayed_lead_prompt()
  local calls = decode_calls()
  -- The loop waits for the manager to confirm the conversation it requested.
  local created = assert(find_call(calls, function(call)
    return call.body.kind == "conversation.fact.append" and call.body.fact.kind == "created"
  end), "relay requests a new lead conversation").body.fact
  local conversation_id = created.conversation_id
  agentic_loop.receive_msg(make_entry("conversation-manager", {
    kind = "conversation.projection.delta",
    conversation_id = conversation_id,
    sequence = 1,
    change = {
      kind = "conversation_created",
      conversation = { provenance = created.provenance },
    },
  }))
  local system_completed = find_call(decode_calls(), function(call)
    return call.body.kind == "conversation.fact.append"
       and type(call.body.fact) == "table"
       and call.body.fact.kind == "message_completed"
       and call.body.fact.conversation_id == conversation_id
  end)
  if system_completed ~= nil then
    agentic_loop.receive_msg(make_entry("conversation-manager", {
      kind = "conversation.projection.delta",
      conversation_id = conversation_id,
      sequence = 2,
      change = {
        kind = "message_completed",
        message = {
          id = system_completed.body.fact.message_id,
          role = "system",
          content = {},
        },
      },
    }))
  end
  calls = decode_calls()
  local load = find_call(calls, function(c)
    return c.body.kind == "mag.load"
       and c.body.entry == "agentic-loop/lead.mag"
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
  -- carrying the sink output content read from the path.
  local out_path = os.tmpname()
  local ofh = io.open(out_path, "w")
  local oversized_output = string.rep("S", 40000)
  ofh:write(oversized_output)
  ofh:close()
  _test.calls_clear()
  feed("mag", {
    kind        = "mag.run_result",
    run_id      = reply.body.output.run_id,
    status      = "completed",
    output_path = out_path,
  })
  assert_eq(lw._internals.state.active_runs[reply.body.output.run_id], nil,
    "run archived after mag.run_result closes it")

  -- The completion is relayed as a new turn on the hosted lead.
  local prompt = relayed_lead_prompt()
  assert_true(type(prompt) == "string",
    "mag.run_result relays a fresh lead turn; got " .. json.encode(_test.calls()))
  assert_true(prompt:find(string.rep("S", 1000), 1, true) ~= nil,
    "the relayed turn carries the oversized sink output content")
  assert_eq(#prompt:match("S+"), #oversized_output,
    "the async relay constructs the full canonical Task before model-context projection")
  assert_true(prompt:find(out_path, 1, true) == nil,
    "the relayed turn does not duplicate the sink output path")

  -- The visible run-result block is appended to the chat surface. It carries
  -- status + run id + the sink output PATH, but NOT the output content (that
  -- rides the relayed turn above; no double-render).
  local block = find_call(decode_calls(), function(c)
    return c.body.kind == "chat.graph_result.append" and c.target == "nefor-tui"
  end)
  assert_true(block ~= nil,
    "mag.run_result appends a chat.graph_result block; got " .. json.encode(_test.calls()))
  assert_eq(block.body.run_id, reply.body.output.run_id,
    "result block names the run id")
  assert_eq(block.body.status, "success", "result block status is success")
  assert_true(type(block.body.output) == "string"
              and block.body.output:find(out_path, 1, true) ~= nil,
    "result block surfaces the sink output path")
  assert_true(block.body.output:find(string.rep("S", 1000), 1, true) == nil,
    "result block must NOT duplicate the relayed output content")

  os.remove(out_path)
end

-- A successful run can still arrive without usable result content when the
-- sink did not inline a result and its persisted output is unreadable. Relay
-- that condition explicitly: the lead must not infer findings from success,
-- while the visible graph result continues to expose the artifact location.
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

  local missing_path = os.tmpname()
  os.remove(missing_path)
  local _, open_error = io.open(missing_path, "r")
  assert_true(type(open_error) == "string", "fixture output file is absent")
  _test.calls_clear()
  feed("mag", {
    kind        = "mag.run_result",
    run_id      = reply.body.output.run_id,
    status      = "completed",
    output_path = missing_path,
  })

  local prompt = relayed_lead_prompt()
  assert_true(type(prompt) == "string",
    "missing output still relays a fresh lead turn; got " .. json.encode(_test.calls()))
  assert_true(prompt:find("result content is unavailable", 1, true) ~= nil,
    "the relayed turn names the missing-content condition")
  assert_true(prompt:find("do not infer or fabricate findings", 1, true) ~= nil,
    "the relayed turn forbids fabricating a result from successful status")
  assert_true(prompt:find("Could not read result output at " .. string.format("%q", missing_path),
    1, true) ~= nil, "the relayed turn names the attempted path")
  assert_true(prompt:find(open_error, 1, true) ~= nil,
    "the relayed turn carries the actual open error")
  assert_eq(lw._internals.state.active_runs[reply.body.output.run_id], nil,
    "the missing artifact does not prevent completion")

  local block = find_call(decode_calls(), function(c)
    return c.body.kind == "chat.graph_result.append" and c.target == "nefor-tui"
  end)
  assert_true(block ~= nil and type(block.body.output) == "string"
              and block.body.output:find(missing_path, 1, true) ~= nil,
    "the visible graph result retains the missing artifact path")
  assert_eq(block.body.status, "success", "artifact read failure does not fail the run")
end

-- The kernel's lifecycle stream drives node statuses (every kernel event
-- carries its run_id — runs are concurrent, the tracker keys by it), and a
-- mag.run_result carrying the sink's result INLINE relays its text without
-- any file read.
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
  assert_eq(lw._internals.state.active_runs[run_id].nodes["worker.entry"].status,
    "done", "a settled firing is done while its actor remains resident")
  feed("mag", { kind = "mag.actor_busy", run_id = run_id, id = "worker.entry" })
  assert_eq(lw._internals.state.active_runs[run_id].nodes["worker.entry"].status,
    "running", "a later firing moves the resident actor back to running")
  feed("mag", { kind = "mag.actor_killed", run_id = run_id, id = "worker.entry" })
  -- An event for a DIFFERENT run must not leak into this one's node table.
  feed("mag", { kind = "mag.actor_killed", run_id = "some-other-run", id = "worker.llm" })
  feed("mag", {
    kind = "mag.run_complete", run_id = run_id, from = "sink",
    result = { text = "INLINE RESULT TEXT" }, persisted = false,
  })

  local missing_path = os.tmpname()
  os.remove(missing_path)
  local open = io.open
  local attempts = 0
  io.open = function(path, mode)
    if path == missing_path then attempts = attempts + 1 end
    return open(path, mode)
  end
  _test.calls_clear()
  feed("mag", {
    kind      = "mag.run_result",
    run_id    = run_id,
    status    = "completed",
    output_path = missing_path,
    persisted = false,
    result    = { from = "worker.llm", kind = "generic-provider.TextAnswer",
                  text = "INLINE RESULT TEXT" },
  })

  io.open = open
  assert_eq(attempts, 0, "inline result never probes the advertised missing file")

  -- The relayed fresh turn carries the inline result text, without a read diagnostic.
  local prompt = relayed_lead_prompt()
  assert_true(type(prompt) == "string",
    "inline mag.run_result relays a fresh lead turn; got " .. json.encode(_test.calls()))
  assert_true(prompt:find("INLINE RESULT TEXT", 1, true) ~= nil,
    "the relayed turn carries the inline result text; got " .. tostring(prompt))
  assert_true(prompt:find("Could not read result output", 1, true) == nil,
    "no read diagnostic when the file was not attempted")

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

-- ------------------------------------------------------------------
-- Execute validators over the modification's actors.
-- ------------------------------------------------------------------

-- Unknown factory against the load-reply registry blocks mag.execute.
do
  fresh()
  write_mag_file("firing-kernel-badfactory-write", "kernel-bad.mag", READ_ONLY_MAG)
  _test.calls_clear()
  execute_mag("firing-kernel-badfactory", "kernel-bad.mag")
  -- Registry omits adapter/llm → validation must reject before execute.
  feed_loaded(read_only_modification(), { "sink", "stub" })

  local calls = decode_calls()
  local exec = find_call(calls, function(c) return c.body.kind == "mag.execute" end)
  assert_eq(exec, nil, "unknown factory blocks mag.execute")
  local err = find_call(calls, function(c)
    return c.body.kind == "tool.result"
       and c.body.id == "firing-kernel-badfactory"
       and type(c.body.error) == "string"
  end)
  assert_true(err ~= nil and err.body.error:find("unknown factory", 1, true) ~= nil,
    "validation rejects the unknown factory with a clear error; got " .. json.encode(_test.calls()))
  assert_true(err.body.error:find("worker.entry", 1, true) ~= nil
              and err.body.error:find("adapter", 1, true) ~= nil,
    "rejection names the offending actor and factory")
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
  m.result = nil -- remove the structural terminal selection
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

-- mag.loaded snapshots qualified factory identities for validation.
do
  fresh()
  feed("mag", {
    kind      = "mag.loaded",
    factory_contracts = factory_contracts({ "sink", "llm", "stub", "run-tool" }),
  })
  local set = lw._internals.state.kernel_factories
  assert_true(type(set) == "table"
              and set["nefor.factory.sink"] == true
              and set["nefor.factory.llm"] == true,
    "mag.loaded populates the factory registry snapshot")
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
-- ------------------------------------------------------------------
-- session_end terminates the active graph
-- ------------------------------------------------------------------

do
  fresh()
  local session_id, producer_id = sessions.current_id(), "fixture-producer"
  local function control(kind, id, producer)
    lw.receive_msg({ origin = "step", payload = json.encode({ type = "event", from = "sessions",
      body = { kind = "sessions." .. kind, session_id = id, producer_id = producer } }) })
  end
  control("session_start", session_id, producer_id)
  write_mag_file("firing-mag-write-end", "session-end.mag", READ_ONLY_MAG)
  _test.calls_clear()
  execute_mag("firing-mag-execute-end", "session-end.mag")
  feed_loaded(read_only_modification())
  local run_id = next(lw._internals.state.active_runs)
  assert_true(type(run_id) == "string", "active_runs has an entry after fresh MAG apply")

  lw._internals.set_graph_status_now(function() return 100 end)
  invoke_tool("status-at-session-end", "mag-status", { run_id = run_id })
  assert_true(next(lw._internals.state.graph_status_cooldowns) ~= nil,
    "mag-status cooldown exists before session_end")
  _test.calls_clear()

  control("session_end", "unrelated", producer_id)
  control("session_end", session_id, "unrelated")
  assert_eq(#decode_calls(), 0, "unrelated ends do not publish teardown")
  assert_true(lw._internals.state.active_runs[run_id] ~= nil, "unrelated ends preserve the run")
  assert_true(next(lw._internals.state.graph_status_cooldowns) ~= nil, "unrelated ends preserve cooldowns")
  control("session_end", session_id, producer_id)
  local after_end = #decode_calls()
  control("session_end", session_id, producer_id)
  assert_eq(#decode_calls(), after_end, "matching end tears down once")
  local calls = decode_calls()
  local kill = find_call(calls, function(c)
    return c.body.kind == "mag.kill_run" and c.body.run_id == run_id
       and c.target == "mag"
  end)
  assert_true(kill ~= nil,
    "session_end emits mag.kill_run for the active kernel run")

  assert_eq(next(lw._internals.state.active_runs), nil,
    "active_runs cleared after termination")
  assert_eq(next(lw._internals.state.graph_status_cooldowns), nil,
    "mag-status cooldown state is cleared at session_end")
end

-- TUI-requested workflow termination settles and renders every run without
-- turning the user's stop decision into replacement lead work.
do
  fresh()
  local registry = lw._internals.run_registry
  local run_ids = {}
  for i = 1, 2 do
    local run_id = registry:mint_run_id()
    lw._internals.register_active_run(run_id,
      { { id = "worker-" .. i, factory = "llm" } }, "worker-" .. i,
      "dispatch-" .. i, "terminated-" .. i, sessions.current_id())
    invoke_tool("wait-terminated-" .. i, "mag-await", { run_id = run_id })
    run_ids[i] = run_id
  end
  _test.calls_clear()
  feed("nefor-tui", { kind = "chat.workflows.terminate_requested", scope = "all" })
  assert_eq(lw._internals.state.active_runs[run_ids[1]].terminate_reason,
    "user-tui-termination", "TUI provenance classifies the first live run")
  assert_eq(lw._internals.state.active_runs[run_ids[2]].terminate_reason,
    "user-tui-termination", "TUI provenance classifies every live run")

  local stopped = {}
  for _, call in ipairs(decode_calls()) do
    assert_true(call.body.kind ~= "mag.kill_all_runs", "bulk stop must not kill the lead host")
    if call.target == "mag" and call.body.kind == "mag.kill_run" then
      stopped[#stopped + 1] = call.body.run_id
    end
  end
  local expected = { table.unpack(run_ids) }; table.sort(expected)
  assert_eq(#stopped, #run_ids, "owner terminates exactly its own runs")
  for i in ipairs(run_ids) do
    assert_eq(stopped[i], expected[i])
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
    assert_true(find_call(calls, function(c)
      return c.body.kind == "tool.result"
        and c.body.id == "wait-terminated-" .. i
        and c.body.error_code == "await_run_killed"
    end) ~= nil, "user-terminated run " .. i .. " still settles its waiter")
  end
  assert_eq(#agentic_loop._internals.state.deferred_queue, 0,
    "user termination creates no deferred lead task")
  assert_eq(#agentic_loop._internals.state.pending_user_inputs, 0,
    "user termination creates no queued lead task")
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
  assert_true(load ~= nil and lw._internals.state.pending_mag_load[load.body.id] ~= nil,
    "file execute compile is pending before cancellation")

  _test.calls_clear()
  feed("tool-gate", { kind = "lead-workflow.tool.cancel", id = "file-pending-execute" })
  assert_eq(lw._internals.state.pending_mag_load[load.body.id], nil,
    "file execute cancel invalidates pending load correlation")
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
  assert_eq(next(lw._internals.state.active_runs), nil,
    "late file responses register no active run")
end

-- A pending load's fallback run name is the file path with "/" as "-", cut to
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
    local pending = load and lw._internals.state.pending_mag_load[load.body.id]
    assert_true(pending ~= nil, "the load for " .. case[1] .. " is pending")
    assert_eq(pending.run_name, case[2], "fallback run name for " .. case[1])
  end
end

-- Session teardown clears every pending file load. Compiler responses arriving
-- after the boundary cannot launch work into the ended or following session.
do
  fresh()
  write_mag_file("file-session-write", "pending-session.mag", READ_ONLY_MAG)
  _test.calls_clear()
  execute_mag("file-session-execute", "pending-session.mag")
  local load = latest_mag_load()
  assert_true(load ~= nil and lw._internals.state.pending_mag_load[load.body.id] ~= nil,
    "file execute compile is pending before session end")

  lw._internals.terminate_active_graph()
  assert_eq(next(lw._internals.state.pending_mag_load), nil,
    "session end clears all pending file loads")
  _test.calls_clear()
  feed("mag", { kind = "mag.loaded", in_reply_to = load.body.id, hash = "sha256:session-late",
    factory_contracts = factory_contracts(),
    artifact = envelope_from_modification(read_only_modification()) })
  feed("mag", { kind = "mag.error", in_reply_to = load.body.id,
    message = "late session compiler failure" })
  local calls = decode_calls()
  assert_eq(find_call(calls, function(c) return c.body.kind == "mag.execute" end), nil,
    "post-session loaded response cannot execute file work")
  assert_eq(find_call(calls, function(c) return c.body.kind == "tool.result" end), nil,
    "post-session loaded/error responses emit no source settlement")
  assert_eq(next(lw._internals.state.active_runs), nil,
    "post-session file responses register no active run")
end

-- Non-root run control is direct-dispatch authority, not graph ancestry. The
-- same actor may await/status/terminate its detached run; every other actor,
-- including the owning run and descendants, receives the same denial.
do
  fresh()
  local registry = lw._internals.run_registry
  local direct_actor = "parent.run-tool"
  local sibling_actor = "sibling.run-tool"
  local child_actor = "child.run-tool"
  local direct_id = registry:mint_run_id()
  lw._internals.register_active_run(direct_id,
    { { id = "worker", factory = "llm" } }, "worker", "dispatch-direct",
    "direct", sessions.current_id(), direct_actor)
  local sibling_id = registry:mint_run_id()
  lw._internals.register_active_run(sibling_id,
    { { id = "sibling", factory = "llm" } }, "sibling", "dispatch-sibling",
    "sibling", sessions.current_id(), sibling_actor)
  local grandchild_id = registry:mint_run_id()
  lw._internals.register_active_run(grandchild_id,
    { { id = "grandchild", factory = "llm" } }, "grandchild", "dispatch-grandchild",
    "grandchild", sessions.current_id(), child_actor)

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

  invoke_tool_with_metadata("direct-wait", "mag-await", { run_id = direct_id }, direct)
  assert_eq(registry.waiter_runs["direct-wait"], direct_id,
    "subagent may await a detached run it directly dispatched")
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
    for _, tool in ipairs({ "mag-await", "mag-status", "mag-terminate" }) do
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
          or code == "await_run_unknown",
        case.label .. " " .. tool .. " has a stable structured denial")
    end
  end

  _test.calls_clear()
  invoke_tool_with_metadata("direct-list", "mag-status", {}, direct)
  reply = find_call(decode_calls(), function(c) return c.body.id == "direct-list" end)
  assert_eq(#reply.body.output.active, 1, "unscoped subagent status lists only direct runs")
  assert_eq(reply.body.output.active[1].run_id, direct_id,
    "unscoped filtering excludes sibling and grandchild runs")

  -- Model-supplied caller_id cannot forge the kernel-stamped actor identity.
  _test.calls_clear()
  feed("tool-gate", { kind = "lead-workflow.tool.invoke", id = "forged", name = "mag-status",
    caller_id = direct_actor, invocation = sibling.invocation, args = { run_id = direct_id } })
  reply = find_call(decode_calls(), function(c) return c.body.id == "forged" end)
  assert_eq(reply.body.output.error_code, "run_control_unauthorized",
    "forged caller metadata is ignored in favor of stamped invocation provenance")

  registry:reset()
  assert_eq(next(registry.dispatcher_runs), nil, "session reset clears dispatcher ownership")
  assert_eq(next(registry.run_dispatchers), nil, "session reset clears reverse ownership")
end

-- Workers have the same fresh-dispatch-only tool contract as the lead,
-- including when they supply a handle for their own directly dispatched child.
do
  fresh()
  local registry = lw._internals.run_registry
  local actor = "parent.run-tool"
  local child_id = registry:mint_run_id()
  lw._internals.register_active_run(child_id, {}, "terminal", "child-dispatch",
    "child", sessions.current_id(), actor)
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

-- ------------------------------------------------------------------
-- double-Esc interrupts DETACHED dispatched runs (the tag-blocking incident)
-- ------------------------------------------------------------------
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
  for id, _ in pairs(lw._internals.state.active_runs) do run_ids[#run_ids + 1] = id end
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
  local run_id = next(lw._internals.state.active_runs)
  assert_true(type(run_id) == "string", "a run is tracked after dispatch")

  local captured
  local orig = relay_completion
  relay_completion = function(c) captured = c end
  _test.calls_clear()

  feed("mag", {
    kind = "mag.run_result", run_id = run_id,
    status = "failed", error = "interrupted by user",
  })
  relay_completion = orig

  assert_true(captured ~= nil,
    "the interrupted run's failure reaches agentic-loop's relay")
  assert_eq(captured.status, "failed", "relay carries the failed status")
  assert_true(type(captured.error) == "string"
    and captured.error:find("interrupted by user") ~= nil,
    "relay carries the interruption reason — not a silent drop")
  assert_eq(next(lw._internals.state.active_runs), nil,
    "the interrupted run is closed out of active_runs")
end

-- (fresh mag apply dispatch cancel propagation) A `tool.cancel` addressed to a
-- fresh `mag apply` DISPATCH firing propagates into that detached run —
-- completeness for the general cancel route.
do
  fresh()
  write_mag_file("firing-c", "run-c.mag", READ_ONLY_MAG)
  execute_mag("firing-exec-c", "run-c.mag")
  feed_loaded(read_only_modification())
  local run_id = next(lw._internals.state.active_runs)
  local run = lw._internals.state.active_runs[run_id]
  assert_eq(run.dispatch_firing_id, "firing-exec-c",
    "the run records its dispatch firing id")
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
  assert_true(lw._internals.state.active_runs[lead_ack.body.output.run_id] ~= nil,
    "lead provenance preserves the awaitable acknowledgement")

  fresh()
  owning_session = sessions.current_id()
  lw._internals.register_active_run("mag-run-provenance", {
    { kind = "initial", actor = { id = "worker.run-tool", factory = "nefor.factory.run-tool" } },
  }, "terminal", "provenance-owner-dispatch", "owner", owning_session)
  _test.calls_clear()
  invoke_tool_with_metadata("provenance-mag-agent", "mag-apply", {
    file = "provenance-attached.mag", content = READ_ONLY_MAG,
  }, { caller_id = "r-agent/cap-1", invocation = invocation(owning_session, "subagent",
    "r-agent/cap-1", nil, "mag-run-provenance") })
  feed_loaded(read_only_modification())
  local detached_exec = find_call(decode_calls(), function(c) return c.body.kind == "mag.execute" end)
  assert_true(detached_exec ~= nil and lw._internals.state.active_runs[detached_exec.body.run_id] ~= nil,
    "subagent file mag is detached and registered under its direct dispatcher")
  assert_eq(detached_exec.body.parent_run_id, "mag-run-provenance",
    "a detached child still names its creator run")
  assert_eq(lw._internals.run_registry.run_dispatchers[detached_exec.body.run_id],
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
  sessions.handle_shutdown()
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

-- mag-await blocks on the canonical terminal event without polling. Multiple
-- waiters receive one canonical result each and suppress automatic delivery.
local function dispatch_awaitable(tag)
  fresh()
  write_mag_file(tag .. "-write", tag .. ".mag", READ_ONLY_MAG)
  _test.calls_clear()
  execute_mag(tag .. "-execute", tag .. ".mag")
  feed_loaded(read_only_modification())
  local ack = find_call(decode_calls(), function(c)
    return c.body.kind == "tool.result" and c.body.id == tag .. "-execute"
  end)
  assert_true(ack ~= nil and ack.body.output.run_id:match("^mag%-run%-%w[%w_-]*$") ~= nil,
    "dispatch returns an opaque awaitable run handle")
  return ack.body.output.run_id
end

do
  local run_id = dispatch_awaitable("await-slow")
  _test.calls_clear()
  invoke_tool("waiter-b", "mag-await", { run_id = run_id })
  invoke_tool("waiter-a", "mag-await", { run_id = run_id })
  assert_eq(#decode_calls(), 0, "active mag-await retains firing with no immediate result")
  assert_eq(lw._internals.run_registry.waiter_runs["waiter-a"], run_id,
    "waiter correlation is retained without polling")
  local relays = 0
  local original = agentic_loop.relay_run_completion
  relay_completion = function(_) relays = relays + 1 end
  feed("mag", { kind = "mag.run_result", run_id = run_id, status = "completed",
    result = { text = "slow output" }, gate_metadata = { source = "gate" } })
  local calls = decode_calls()
  for _, id in ipairs({ "waiter-a", "waiter-b" }) do
    local replies = find_calls(calls, function(c)
      return c.body.kind == "tool.result" and c.body.id == id
    end)
    assert_eq(#replies, 1, id .. " receives exactly one result")
    assert_eq(replies[1].body.output.result.text, "slow output",
      id .. " receives canonical output")
    assert_eq(replies[1].body.output.gate_metadata.source, "gate",
      id .. " receives terminal metadata pass-through")
  end
  assert_eq(relays, 0, "explicit waiters suppress automatic asynchronous delivery")
  assert_eq(find_call(calls, function(c) return c.body.kind == "chat.error.append" end), nil,
    "suppression is not a delivery error")
  _test.calls_clear()
  feed("mag", { kind = "mag.run_result", run_id = run_id, status = "completed" })
  relay_completion = original
  assert_eq(#decode_calls(), 0, "duplicate terminal event is a total no-op")
  assert_eq(relays, 0, "duplicate terminal event cannot trigger automatic delivery")

  invoke_tool("already-done", "mag-await", { run_id = run_id })
  local immediate = find_call(decode_calls(), function(c)
    return c.body.kind == "tool.result" and c.body.id == "already-done"
  end)
  assert_true(immediate ~= nil and immediate.body.output.result.text == "slow output",
    "retained completed run returns immediately")
end

-- Canonical await retention is independent of the legacy mag-status
-- projection. An output_path-only success keeps the old structural terminal
-- result summary, while await returns the complete canonical terminal body.
do
  local run_id = dispatch_awaitable("status-compat")
  local terminal = lw._internals.state.active_runs[run_id].terminal
  _test.calls_clear()
  invoke_tool("status-compat-wait", "mag-await", { run_id = run_id })
  feed("mag", { kind = "mag.run_result", run_id = run_id, status = "completed",
    output_path = "/tmp/status-compat.txt", metadata = { canonical = true } })
  local waiter = find_call(decode_calls(), function(c)
    return c.body.kind == "tool.result" and c.body.id == "status-compat-wait"
  end)
  assert_eq(waiter.body.output.output_path, "/tmp/status-compat.txt",
    "await receives the canonical output_path payload")
  assert_eq(waiter.body.output.metadata.canonical, true,
    "await retains canonical terminal metadata")
  local summary = lw._internals.summarize_run(lw._internals.state.completed_runs[#lw._internals.state.completed_runs])
  assert_eq(summary.result[terminal].output.output_path, "/tmp/status-compat.txt",
    "mag-status keeps the prior structural terminal result projection")
  assert_eq(summary.output_path, nil,
    "mag-status does not leak canonical-only top-level output_path")

  run_id = dispatch_awaitable("status-failure-fallback")
  _test.calls_clear()
  feed("mag", { kind = "mag.run_result", run_id = run_id, status = "failed" })
  summary = lw._internals.summarize_run(lw._internals.state.completed_runs[#lw._internals.state.completed_runs])
  assert_eq(summary.error, "mag run failed",
    "failed mag-status summary exposes actionable fallback error")
end

-- Failed and killed terminals preserve typed status/error semantics.
do
  for _, case in ipairs({
    { name = "failed", code = "await_run_failed", error = "worker failed", duration_ms = 3210 },
    { name = "killed", code = "await_run_killed", error = "stopped", duration_ms = 6543 },
  }) do
    local run_id = dispatch_awaitable("await-" .. case.name)
    invoke_tool("wait-" .. case.name, "mag-await", { run_id = run_id })
    _test.calls_clear()
    feed("mag", { kind = "mag.run_result", run_id = run_id, status = case.name,
      error = case.error, duration_ms = case.duration_ms, metadata = { passthrough = true } })
    local reply = find_call(decode_calls(), function(c)
      return c.body.kind == "tool.result" and c.body.id == "wait-" .. case.name
    end)
    assert_true(reply ~= nil and reply.body.error_code == case.code,
      case.name .. " waiter receives stable typed error")
    assert_eq(reply.body.status, case.name, case.name .. " status is preserved")
    assert_eq(reply.body.terminal.duration_ms, case.duration_ms,
      case.name .. " runtime-owned duration is preserved")
    assert_eq(reply.body.terminal.metadata.passthrough, true,
      case.name .. " canonical metadata is preserved")
  end
end

-- Canceling one waiter detaches only it; no kernel control or source result is
-- emitted, the run and other waiters continue.
do
  local run_id = dispatch_awaitable("await-cancel")
  _test.calls_clear()
  invoke_tool("cancel-me", "mag-await", { run_id = run_id })
  invoke_tool("keep-me", "mag-await", { run_id = run_id })
  feed("tool-gate", { kind = "lead-workflow.tool.cancel", id = "cancel-me" })
  assert_eq(find_call(decode_calls(), function(c)
    return c.body.kind == "mag.kill_run" or c.body.kind == "mag.interrupt_run"
  end), nil, "waiter cancellation never cancels the run")
  assert_true(lw._internals.state.active_runs[run_id] ~= nil,
    "run remains active after waiter cancellation")
  _test.calls_clear()
  feed("mag", { kind = "mag.run_result", run_id = run_id, status = "completed",
    result = { text = "after cancel" } })
  local calls = decode_calls()
  assert_eq(find_call(calls, function(c)
    return c.body.kind == "tool.result" and c.body.id == "cancel-me"
  end), nil, "canceled waiter receives no late source result")
  assert_true(find_call(calls, function(c)
    return c.body.kind == "tool.result" and c.body.id == "keep-me"
  end) ~= nil, "other waiter receives the terminal result")
end

-- mag-terminate retains a terminating run and its waiter until canonical
-- killed confirmation. Session end instead settles waiters and clears state.
do
  local run_id = dispatch_awaitable("await-terminate")
  _test.calls_clear()
  invoke_tool("termination-waiter", "mag-await", { run_id = run_id })
  invoke_tool("termination-request", "mag-terminate", { run_id = run_id })
  assert_eq(lw._internals.state.active_runs[run_id].phase, "terminating",
    "termination marks rather than archives the run")
  assert_eq(find_call(decode_calls(), function(c)
    return c.body.kind == "tool.result" and c.body.id == "termination-waiter"
  end), nil, "waiter stays blocked while terminating")
  _test.calls_clear()
  feed("mag", { kind = "mag.run_result", run_id = run_id, status = "killed" })
  local reply = find_call(decode_calls(), function(c)
    return c.body.kind == "tool.result" and c.body.id == "termination-waiter"
  end)
  assert_true(reply ~= nil and reply.body.error_code == "await_run_killed",
    "canonical killed result settles terminating waiter")

  run_id = dispatch_awaitable("await-session")
  invoke_tool("session-waiter", "mag-await", { run_id = run_id })
  _test.calls_clear()
  lw._internals.terminate_active_graph(sessions.current_id())
  reply = find_call(decode_calls(), function(c)
    return c.body.kind == "tool.result" and c.body.id == "session-waiter"
  end)
  assert_true(reply ~= nil and reply.body.error_code == "await_run_session_ended",
    "session end settles waiter with a typed error")
  assert_eq(lw._internals.run_registry.waiter_runs["session-waiter"], nil,
    "session end leaks no waiter correlation")
  _test.calls_clear()
  feed("mag", { kind = "mag.run_result", run_id = run_id, status = "killed" })
  assert_eq(#decode_calls(), 0, "late session terminal is ignored")
end

-- Malformed, unknown, wrong-session, and expired handles fail directly.
do
  fresh()
  for _, case in ipairs({
    { id = "malformed", run_id = "bad handle", code = "await_run_malformed" },
    { id = "unknown", run_id = "mag-run-rg-1-2-3", code = "await_run_unknown" },
  }) do
    invoke_tool(case.id, "mag-await", { run_id = case.run_id })
    local reply = find_call(decode_calls(), function(c)
      return c.body.kind == "tool.result" and c.body.id == case.id
    end)
    assert_true(reply ~= nil and reply.body.error_code == case.code,
      case.code .. " is returned directly")
    _test.calls_clear()
  end
  local registry = lw._internals.run_registry
  local other_session = registry:register({ run_id = registry:mint_run_id(), run_name = "other",
    session_id = "other-session", terminal = "worker" })
  invoke_tool("wrong", "mag-await", { run_id = other_session.run_id })
  local wrong = find_call(decode_calls(), function(c)
    return c.body.kind == "tool.result" and c.body.id == "wrong"
  end)
  assert_true(wrong ~= nil and wrong.body.error_code == "await_run_wrong_session",
    "wrong-session handle is distinguishable from unknown")

  fresh()
  registry = lw._internals.run_registry
  local retained = {}
  for i = 1, 65 do
    local run = registry:register({ run_id = registry:mint_run_id(), run_name = "boundary-" .. i,
      session_id = sessions.current_id(), terminal = "worker" })
    retained[i] = run.run_id
    registry:settle(run.run_id, { status = "completed", result = { text = tostring(i) } })
  end
  assert_eq(#registry.completed_runs, 64, "production retention keeps exactly 64 terminal outcomes")
  local _, boundary_error = registry:lookup(retained[1], sessions.current_id())
  assert_eq(boundary_error.error_code, "await_run_expired", "the 65th terminal expires exactly the oldest outcome")
  assert_true(registry:get(retained[2]) ~= nil and registry:get(retained[65]) ~= nil,
    "retention boundary preserves outcomes 2 through 65")

  registry.tombstone_limit = 2
  registry:add_tombstone("mag-run-prune-a", sessions.current_id())
  registry:add_tombstone("mag-run-prune-b", sessions.current_id())
  registry:add_tombstone("mag-run-prune-c", sessions.current_id())
  assert_eq(registry.tombstones["mag-run-prune-a"], nil,
    "tombstone retention prunes the oldest ownership marker")
  assert_true(registry.tombstones["mag-run-prune-b"] ~= nil
      and registry.tombstones["mag-run-prune-c"] ~= nil,
    "tombstone pruning retains the newest bounded markers")
  registry.tombstone_limit = 256

  fresh()
  registry = lw._internals.run_registry
  registry.terminal_limit = 1
  local first = registry:register({ run_id = registry:mint_run_id(), run_name = "first",
    session_id = sessions.current_id(), terminal = "worker" })
  registry:settle(first.run_id, { status = "completed", result = { text = "first" } })
  local second = registry:register({ run_id = registry:mint_run_id(), run_name = "second",
    session_id = sessions.current_id(), terminal = "worker" })
  registry:settle(second.run_id, { status = "completed", result = { text = "second" } })
  invoke_tool("expired", "mag-await", { run_id = first.run_id })
  local expired = find_call(decode_calls(), function(c)
    return c.body.kind == "tool.result" and c.body.id == "expired"
  end)
  assert_true(expired ~= nil and expired.body.error_code == "await_run_expired",
    "displaced terminal outcome leaves an expired tombstone")
  registry.terminal_limit = 64
end

-- Build routing is shared by preview and apply; diagnostic status cannot
-- resurrect canceled work. The cold-path suite above remains opt-out coverage.
for _, status in ipairs({ "miss", "hit" }) do
  for _, action in ipairs({ "compile", "apply" }) do
    fresh()
    lw._internals.configure { project_build = { cache_dir = "/persistent/cache" },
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
  lw._internals.configure { project_build = { cache_dir = "/persistent/cache" } }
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
package.preload["nefor-tui"] = function()
  local nil_sentinel = {}
  return { widget = {}, util = { NIL = nil_sentinel, shallow_merge = function(base, patch)
    local result = {}
    for key, value in pairs(base) do result[key] = value end
    for key, value in pairs(patch) do
      result[key] = value
      if value == nil_sentinel then result[key] = nil end
    end
    return result
  end } }
end
local chat = require("libs.chat.controller").default_handlers()

-- Show one error if the owner is gone at completion or the delivery receipt
-- is negative, even when the parent terminal crosses the receipt in flight.
for _, order in ipairs({ "receipt-first", "parent-first", "owner-gone" }) do
  fresh()
  local registry = lw._internals.run_registry
  local parent_id, child_id = registry:mint_run_id(), registry:mint_run_id()
  local request = "request-delivery-rejected"
  lw._internals.register_active_run(parent_id, {}, "terminal", "parent-dispatch",
    "parent", sessions.current_id(), nil, nil, { request })
  lw._internals.register_active_run(child_id, {}, "terminal", "child-dispatch",
    "child", sessions.current_id(), "owner.run-tool", nil, { request })
  local child = registry:get(child_id)
  child.deferred_call_id = "child-invocation"
  child.deferred_parent_run_id = parent_id
  child.deferred_acknowledged = true
  local terminal = { kind = "mag.run_result", run_id = child_id,
    status = "completed", result = { text = "child result" } }
  local parent_terminal = { kind = "mag.run_result", run_id = parent_id,
    status = "completed", result = { text = "parent result" } }
  local receipt = { kind = "mag.deferred_reply_received", id = child.deferred_call_id, accepted = false }
  agentic_loop._internals.request_lifecycle:set_terminal({ request }, "success", "lead answer")
  local original_relay = relay_completion
  relay_completion = function() return false end
  if order == "owner-gone" then
    feed("mag", parent_terminal)
    feed("mag", terminal)
    assert_eq(find_call(decode_calls(), function(c) return c.body.kind == "mag.deferred_reply" end), nil,
      "no attempt to deliver to a gone owner")
  else
    feed("mag", terminal)
    assert_true(find_call(decode_calls(), function(c)
      return c.body.kind == "mag.deferred_reply" and c.body.id == child.deferred_call_id
    end) ~= nil, "completion uses the issuing invocation")
    _test.calls_clear()
    if order == "parent-first" then feed("mag", parent_terminal) else feed("mag", receipt) end
    assert_eq(find_call(decode_calls(), function(c) return c.body.kind == "agentic_loop.request_completed" end), nil,
      "neither the receipt nor the parent terminal alone completes the request")
    if order == "parent-first" then feed("mag", receipt) else feed("mag", parent_terminal) end
  end
  relay_completion = original_relay
  feed("mag", receipt)
  feed("mag", terminal)
  local calls = decode_calls()
  assert_eq(find_call(calls, function(c) return c.body.kind == "mag.interrupt_run" end), nil,
    "rejected delivery does not cancel other request work")
  local completions = find_calls(calls, function(c) return c.body.kind == "agentic_loop.request_completed" end)
  assert_eq(#completions, 1, "the request settles once")
  assert_eq(completions[1].body.status, "error")
  assert_eq(completions[1].body.answer, "lead answer")
  assert_eq(completions[1].body.error.code, "completion_undeliverable")
  assert_eq(completions[1].body.error.run_id, child_id)

  local notices = find_calls(calls, function(c) return c.body.kind == "chat.error.append" end)
  assert_eq(#notices, 1, "one visible error even after repeating the receipt and terminal")
  assert_eq(notices[1].target, "nefor-tui")
  local notice = notices[1].body
  assert_true(not json.encode(notice):find("child result", 1, true), "child payload is not visible")
  local state = chat["conversation.active.changed"]({
    kind = "conversation.active.changed", conversation_id = "lead",
  }, { entries = {}, turn_started_at = 1 })
  local project = chat["conversation.projection.delta"]
  local function delta(change)
    state = project({ kind = "conversation.projection.delta", conversation_id = "lead", change = change }, state)
  end
  delta { kind = "turn_started", turn_id = "lead-turn", run_id = parent_id }
  state = chat["chat.input.submit"]({ _event_source = "startup", text = "another prompt",
    submission_id = "next" }, state)
  local queued = state.entries[1]
  local function check_queued_input()
    assert_eq(state.pending_user_echo_id, queued.local_id, "the queued submission still awaits its echo")
    assert_eq(#state.pending_submission_ids, 1, "exactly one submission awaits its echo")
    assert_eq(state.pending_submission_ids[1], "next", "the pending submission ID is unchanged")
    assert_eq(state.entries[1].local_id, queued.local_id, "the queued input stays in place")
    assert_eq(state.entries[1].text, "another prompt", "the queued input text is unchanged")
  end

  state = chat[notice.kind](notice, state)
  assert_eq(state.entries[2].kind, "error")
  assert_eq(state.entries[2].title, "Detached result undeliverable")
  assert_true(state.pending and state.turn_started_at == 1,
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

-- A gate write can fail before the OS exit is observed. This must fail the
-- whole request as unknown, while retaining the surviving MAG authority's
-- obligation until its real terminal arrives.
for _, kind in ipairs({ "ncp.delivery_failed", "engine.plugin_transport_failed", "engine.plugin_delivery_lost" }) do
  fresh()
  local registry = lw._internals.run_registry
  local run_id = registry:mint_run_id()
  local request_id = "gate-delivery-request"
  lw._internals.register_active_run(run_id, {}, "terminal", "gate-delivery-dispatch",
    "gate-delivery-run", sessions.current_id(), nil, nil, { request_id })
  feed("mag", { kind = "mag.run_started", run_id = run_id })
  _test.calls_clear()
  feed("engine", { kind = kind, peer = "tool-gate", plugin = "tool-gate", extent = "unknown" })
  local calls = decode_calls()
  assert_true(find_call(calls, function(c)
    return c.body.kind == "mag.interrupt_run" and c.body.run_id == run_id
  end) ~= nil, "gate loss cancels accepted work through the surviving kernel")
  assert_eq(find_call(calls, function(c) return c.body.kind == "agentic_loop.request_completed" end), nil,
    "gate loss cannot fabricate a MAG terminal")
  feed("mag", { kind = "mag.run_result", run_id = run_id, status = "killed" })
  local completed = assert(find_call(decode_calls(), function(c)
    return c.body.kind == "agentic_loop.request_completed" and c.body.request_id == request_id
  end))
  assert_eq(completed.body.status, "error")
  assert_eq(completed.body.error.code, "capability_lost")
  assert_eq(completed.body.error.authority, "tool-gate")
  assert_eq(completed.body.error.outcome, "unknown")
end

-- A failure report's origin and the failed delivery destination are distinct.
-- A provider or frontend failure does not invalidate the tool workflow.
for _, body in ipairs({
  { kind = "ncp.delivery_failed", peer = "unrelated-provider", extent = "none",
    correlations = {{ kind = "unrelated-provider.tool.invoke", id = "unrelated-call" }} },
  { kind = "ncp.delivery_failed", peer = "unrelated-provider", extent = "unknown" },
  { kind = "engine.plugin_transport_failed", plugin = "nefor-tui" },
  { kind = "engine.plugin_delivery_lost", plugin = "nefor-tui" },
}) do
  fresh()
  local registry = lw._internals.run_registry
  local run_id = registry:mint_run_id()
  lw._internals.register_active_run(run_id, {}, "terminal", "surviving-dispatch",
    "surviving-run", sessions.current_id())
  feed("mag", { kind = "mag.run_started", run_id = run_id })
  invoke_tool("surviving-waiter", "mag-await", { run_id = run_id })
  _test.calls_clear()
  feed(body.kind == "ncp.delivery_failed" and "tool-gate" or "engine", body)
  assert_eq(#decode_calls(), 0, "unrelated destination must not settle calls or interrupt runs")
  assert_eq(registry:get(run_id).status, "running")
  feed("mag", { kind = "mag.run_result", run_id = run_id, status = "completed",
    result = { text = "survived" } })
  local completed = assert(tool_result("surviving-waiter"))
  assert_eq(completed.body.output.result.text, "survived", "MAG still completes the workflow")
end

-- The reader has accepted a terminal line, but NCP egress observes a closed
-- writer before the broker dispatches that line and then reports the fault.
for _, wrapped in ipairs({ true, false }) do
  fresh()
  local ncp = require("core.ncp")
  ncp.set_protocol_name("fixture-config")
  ncp._reset()
  ncp._test_set_ready("mag", true)
  if wrapped then
    ncp._test_set_transforms("mag", require("core.actor").identity_spec("mag", { "mock-mag" }))
  end

  local registry = lw._internals.run_registry
  local function start_run(waiter)
    local id = registry:mint_run_id()
    lw._internals.register_active_run(id, {}, "terminal", waiter .. "-dispatch", waiter, sessions.current_id())
    feed("mag", { kind = "mag.run_started", run_id = id })
    invoke_tool(waiter, "mag-await", { run_id = id })
    return id
  end
  local completed = start_run("buffered-terminal")
  local missing = start_run("missing-terminal")
  local accepted_line = make_entry("mag", { kind = "mag.run_result", run_id = completed,
    status = "completed", result = { text = "actual result" } }).payload
  _test.calls_clear()

  local deliver, error_kind = nefor.engine.deliver, nefor.engine.error_kind
  local writer_error = {}
  nefor.engine.deliver = function(peer)
    assert_eq(peer, "mag")
    error(writer_error, 0)
  end
  nefor.engine.error_kind = function(err)
    if err == writer_error then return "writer_closed" end
  end
  local step = make_entry("step", { kind = "mag.interrupt_run", run_id = completed })
  step.target = "mag"
  ncp.dispatch({ step })
  nefor.engine.deliver, nefor.engine.error_kind = deliver, error_kind

  local published = assert(_test.calls()[1], "NCP publishes the actual egress diagnostic")
  assert_eq(json.decode(published.payload).body.kind, "ncp.delivery_failed")
  lw.receive_msg({ origin = "step", payload = published.payload })
  assert_eq(registry:get(completed).status, "running", "writer rejection cannot preempt a buffered terminal")
  assert_eq(registry:get(missing).status, "running", "writer rejection cannot revoke unrelated run authority")
  assert_eq(tool_result("buffered-terminal"), nil)
  assert_eq(tool_result("missing-terminal"), nil)

  local next_call = #_test.calls() + 1
  ncp.invoke_from_plugin("mag", accepted_line)
  lw.receive_msg({ origin = "step", payload = assert(_test.calls()[next_call]).payload })
  assert_eq(registry:get(completed).status, "completed")
  assert_eq(tool_result("buffered-terminal").body.output.result.text, "actual result")
  assert_eq(registry:get(missing).status, "running")

  local fault = { kind = "engine.plugin_transport_failed", plugin = "mag", phase = "write",
    reason = { kind = "write_io" } }
  feed("engine", fault)
  feed("engine", fault)
  assert_eq(registry:get(completed).status, "completed")
  assert_eq(registry:get(missing).status, "unknown")
  assert_eq(registry:get(missing).canonical_body, nil)
  assert_eq(tool_result("missing-terminal").body.error_code, "await_run_authority_lost")
  for _, waiter in ipairs({ "buffered-terminal", "missing-terminal" }) do
    assert_eq(#find_calls(decode_calls(), function(call)
      return call.body.kind == "tool.result" and call.body.id == waiter
    end), 1, waiter .. " settles exactly once")
  end
  ncp._reset()
end

-- The live capability observation, not process exit timing, reconciles unknown
-- delivery extent. Known-none delivery errors reject only their correlation.
for _, kind in ipairs({ "ncp.delivery_failed", "engine.plugin_transport_failed", "engine.plugin_delivery_lost" }) do
  fresh()
  local registry = lw._internals.run_registry
  local run_id = registry:mint_run_id()
  lw._internals.register_active_run(run_id, {}, "terminal", "delivery-dispatch",
    "delivery-run", sessions.current_id(), nil, nil, { "delivery-request" })
  feed("mag", { kind = "mag.run_started", run_id = run_id })
  invoke_tool("delivery-waiter", "mag-await", { run_id = run_id })
  _test.calls_clear()
  feed("engine", { kind = "ncp.delivery_failed", peer = "mag", extent = "none",
    correlations = {{ kind = "mag.host.input", run_id = "host", id = "steer" }} })
  assert_eq(tool_result("delivery-waiter"), nil, "a rejected Steer cannot fail a child waiter")
  assert_true(registry:get(run_id).status ~= "unknown", "child remains under MAG authority")
  feed("engine", { kind = kind, peer = "mag", plugin = "mag", extent = "unknown" })
  local waiter = assert(tool_result("delivery-waiter"))
  assert_eq(waiter.body.error_code, "await_run_authority_lost")
  assert_eq(registry:get(run_id).status, "unknown")
  assert_eq(registry:get(run_id).canonical_body, nil)
  _test.calls_clear()
  feed("engine", { kind = kind, peer = "mag", plugin = "mag", extent = "unknown" })
  assert_eq(#decode_calls(), 0, "duplicate uncertainty is inert")
end

do
  fresh()
  controlled_grace()
  local run_id = start_file_run("delivery-none", "delivery-none.mag")
  _test.calls_clear()
  feed("engine", { kind = "ncp.delivery_failed", peer = "mag", extent = "none",
    error_kind = "unavailable", message = "disconnected", correlations = { { kind = "mag.execute", id = run_id } } })
  local result = assert(tool_result("delivery-none"))
  assert_eq(result.body.error_code, "await_run_rejected")
  assert_eq(lw._internals.run_registry:get(run_id).canonical_body, nil)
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

  feed("engine", { kind = "engine.plugin_delivery_lost", peer = "mag", plugin = "mag", extent = "unknown" })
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

  invoke_tool("fresh-apply-after-loss", "mag-apply", { file = "fresh.mag", content = READ_ONLY_MAG })
  feed_loaded(read_only_modification())
  assert_eq(gate.answers["fresh-apply-after-loss"].decision, "safe")
  assert_true(find_call(decode_calls(), function(c) return c.body.kind == "mag.execute" end) ~= nil,
    "a fresh safe assessment can launch work after loss")
end

-- MAG authority loss finalizes registry handles and whole requests without
-- inventing a kernel terminal.
do
  fresh()
  local registry = lw._internals.run_registry
  local run_id = registry:mint_run_id()
  local request_id = "request-authority-lost"
  lw._internals.register_active_run(run_id, {}, "terminal", "authority-dispatch",
    "authority-run", sessions.current_id(), nil, nil, { request_id })
  agentic_loop._internals.request_lifecycle:set_terminal(
    { request_id }, "success", "stale success")
  invoke_tool("authority-waiter", "mag-await", { run_id = run_id })
  _test.calls_clear()

  assert_eq(lw.reconcile_mag_authority_loss("MAG process disappeared"), 1)
  assert_eq(lw.reconcile_mag_authority_loss("duplicate death"), 0,
    "authority reconciliation is idempotent")
  local calls = decode_calls()
  local waiter = find_call(calls, function(c)
    return c.body.kind == "tool.result" and c.body.id == "authority-waiter"
  end)
  assert_true(waiter ~= nil and waiter.body.error_code == "await_run_authority_lost",
    "awaiters receive an explicit unknown authority-loss outcome")
  local completed = find_call(calls, function(c)
    return c.body.kind == "agentic_loop.request_completed" and c.body.request_id == request_id
  end)
  assert_true(completed ~= nil, "accepted request receives durable completion")
  assert_eq(completed.body.status, "error")
  assert_eq(completed.body.error.code, "mag_authority_lost")
  assert_eq(completed.body.error.outcome, "unknown")
  assert_eq(find_call(calls, function(c) return c.body.kind == "mag.run_result" end), nil,
    "surviving lifecycle owners never fabricate mag.run_result")
  local retained = registry:get(run_id)
  assert_eq(retained.status, "unknown")
  assert_eq(retained.canonical_body, nil)
  assert_eq(next(registry.active_runs), nil)

  _test.calls_clear()
  feed("mag", { kind = "mag.run_result", run_id = run_id, status = "completed" })
  assert_eq(#decode_calls(), 0, "late terminals cannot reclassify authority loss")
end

-- A publication failure at the invocation boundary settles the tool call
-- with an error and leaves later invocations usable.
do
  fresh()
  local encode = json.encode
  json.encode = function(value)
    if value.body and value.body.kind == "tool.result" and value.body.output then
      error("encoding rejected by test boundary")
    end
    return encode(value)
  end
  invoke_tool("encoding-status", "mag-status", {})
  json.encode = encode
  local result = assert(tool_result("encoding-status"))
  assert_true(result.body.error:find("prior effects are unknown", 1, true) ~= nil)
  _test.calls_clear()
  lw._internals.set_graph_status_now(function() return os.time() + 100 end)
  invoke_tool("next-status", "mag-status", {})
  assert_true(assert(tool_result("next-status")).body.error == nil, "subsequent work succeeds")
end

do
  fresh()
  feed("engine", { kind = "ncp.delivery_failed", peer = "basic-tools", extent = "none",
    correlations = {{ kind = "basic-tools.capability.invoke", id = "actual-inner" }} })
  assert_eq(tool_result("actual-inner"), nil, "private native correlations never settle a gate call")
end

-- A terminal delivery failure comes from surviving run authority, not a
-- process-death guess. It settles waiters once and retains persisted files.
do
  fresh()
  local registry = lw._internals.run_registry
  local run_id = registry:mint_run_id()
  lw._internals.register_active_run(run_id, {}, "terminal", "output-dispatch",
    "output-run", sessions.current_id())
  feed("mag", { kind = "mag.run_started", run_id = run_id })
  invoke_tool("output-waiter", "mag-await", { run_id = run_id })
  local terminal = { kind = "mag.run_result", run_id = run_id, status = "failed",
    failure = "output_delivery", error = "output rejected; effects unknown",
    persisted = true, output_path = "/retained/output.json" }
  feed("mag", terminal)
  assert_true(tool_result("output-waiter") ~= nil)
  assert_eq(registry:get(run_id).canonical_body.output_path, terminal.output_path)
  _test.calls_clear()
  feed("mag", terminal)
  assert_eq(tool_result("output-waiter"), nil, "duplicate terminal is inert")
end

do
  fresh()
  lw._internals.set_graph_status_now(function() error("trusted invariant") end)
  local ok, err = pcall(invoke_tool, "invariant-status", "mag-status", {})
  assert_eq(ok, false, "trusted invariant failures remain exceptional")
  assert_true(tostring(err):find("trusted invariant", 1, true) ~= nil)
  assert_eq(tool_result("invariant-status"), nil)
end

do
  fresh()
  local registry = lw._internals.run_registry
  local run_id = registry:mint_run_id()
  lw._internals.register_active_run(run_id, {}, "terminal", "invalid-output",
    string.char(255), sessions.current_id())
  invoke_tool("invalid-utf8-result", "mag-status", {run_id = run_id})
  local result = assert(tool_result("invalid-utf8-result"))
  assert_eq(result.body.error_code, "output_rejected", "encoding fallback retains real invocation id")
  _test.calls_clear()
  invoke_tool("usable-status", "mag-status", {run_id = "unknown"})
  assert_true(tool_result("usable-status") ~= nil)
end

-- ------------------------------------------------------------------
-- per-node MAG workspaces
-- ------------------------------------------------------------------
--
-- Every calling node writes MAG source into its own folder inside its run's
-- folder: `runs/<run id>/<logical node path>/`, the path the sidebar
-- projection nests. The lead keeps `lead/` until its key is decided.

local function agent_actors(id)
  return {
    { kind = "initial", actor = { id = id .. ".llm", factory = "nefor.factory.llm", params = {} } },
    { kind = "initial", actor = { id = id .. ".run-tool", factory = "nefor.factory.run-tool",
      params = { conversation_peer = id .. ".llm" } } },
  }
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

local function register_node_run(run_id, inventory, nodes, dispatcher)
  local run = lw._internals.register_active_run(run_id, inventory, "terminal",
    "dispatch-" .. run_id, run_id, sessions.current_id(), dispatcher)
  run.logical_nodes = nodes
  return run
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
  lw._internals.configure { project_build = { cache_dir = "/persistent/cache" },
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
  lw._internals.configure({ agent_system = "agent base", compose_context = function(base, opts)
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
    { "review-stage", "review-stage" }, { "worker_2.llm", "worker_2.llm" },
    { "Worker", "%57orker" }, { "worker", "worker" },
    { "a/b", "a%2Fb" }, { "a%2Fb", "a%252%46b" }, { "a%2fb", "a%252fb" }, { "items:0", "items%3A0" },
    { ".", "%2E" }, { "..", "%2E." }, { ".hidden", "%2Ehidden" }, { "a b", "a%20b" },
    { "é", "%C3%A9" }, { "e\204\129", "e%CC%81" }, { "nul\0byte", "nul%00byte" },
  }
  local seen = {}
  for _, case in ipairs(cases) do
    assert_eq(encode(case[1]), case[2], "segment encoding of " .. case[2])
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

  -- A workspace shares its run's folder with the runtime's `<actor>.output`
  -- files, so no directory name may end in that suffix.
  for _, case in ipairs({
    { "worker.output", "worker%2Eoutput" }, { "task.output", "task%2Eoutput" },
    { ".output", "%2Eoutput" }, { "a.output.b", "a.output.b" }, { "output", "output" },
    { "x.OUTPUT", "x.%4F%55%54%50%55%54" },
  }) do
    assert_eq(encode(case[1]), case[2], "segment encoding of " .. case[2])
    assert_true(case[2]:lower():sub(-7) ~= ".output", "a folder never takes an output file's name")
    assert_eq(seen[case[2]:lower()], nil, "the suffix rule shares no folder either")
    seen[case[2]:lower()] = case[1]
  end
  assert_true(assert(workspace_store.node_workspace("s", "mag-run-x", { "worker.output" }))
    :match("/s/mag/runs/mag%-run%-x/worker%%2Eoutput$") ~= nil)

  -- The run folder is the runtime's too, so a run id is used as given or not
  -- at all.
  for _, run_id in ipairs({ "Mag-run", "mag/run", "mag run", ".mag-run", "-mag-run", "mag-run-",
      "mag-run.output", "" }) do
    local dir, run_error = workspace_store.node_workspace("s", run_id, { "a" })
    assert_eq(dir, nil, "run id " .. run_id .. " is rejected rather than rewritten")
    assert_true(run_error:find("not usable as a folder name", 1, true) ~= nil)
  end

  local nested = assert(workspace_store.node_workspace("s", "mag-run-x", { "a", "b" }))
  local slashed = assert(workspace_store.node_workspace("s", "mag-run-x", { "a/b" }))
  assert_true(nested ~= slashed, "a nested path and a name containing a slash stay apart")
  assert_true(nested:match("/s/mag/runs/mag%-run%-x/a/b$") ~= nil)
  assert_eq(select(1, workspace_store.node_workspace("s", "mag-run-x", {})), nil,
    "a workspace needs a node path")
  assert_eq(select(1, workspace_store.node_workspace("s", "mag-run-x", { "a", "" })), nil,
    "an empty node name is rejected")
end

-- ------------------------------------------------------------------
-- Workflow approval: mag-apply decides a workflow as a unit
-- ------------------------------------------------------------------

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

  local APPROVAL_FACTORIES = { "adapter", "llm", "run-tool", "sink", "stub", "tool-result",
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
    lw._internals.configure_approval { decide_capability = decide_capability }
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
    lw._internals.configure_approval { decide_capability = function(...)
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
    lw._internals.configure_approval { decide_capability = function() error("agent judges are noops") end }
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
    local nested_run = lw._internals.state.active_runs[nested_run_id]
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
          lw._internals.configure_approval { decide_capability = tool_lib.decision {
            tool_lib.source { name = "empty", tools = {}, emit = function() end } } }
        end },
      "mag-apply: the workflow could not be assessed:\n"
      .. "- node `list`: no tool `shell.script` defines what this capability means\n"
      .. "- node `other`: no tool `shell.script` defines what this capability means")
    undecidable(program({ script("list", "ls") }), "Default",
      { configure = function()
          lw._internals.configure_approval { decide_capability = function()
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

  -- Only a correlated kernel invocation or the configured gate's explicit
  -- operator ingress can authorize compilation, even when policy is supplied.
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
      { "operator-wrong-policy", function(body) body.invocation = nil; body.operator_ingress = true end },
      { "operator-forged-origin", function(body)
        body.invocation = nil
        body.approval_policy = "Default"
        body.operator_ingress = true
      end, "untrusted", "tool-gate" },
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

    for _, status in ipairs({ "completed", "killed", "rejected" }) do
      configured()
      local session_id = sessions.current_id()
      local loop = agentic_loop._internals
      local request_id = "unrelated-lead-request"
      local request = loop.request_lifecycle:accept(request_id, session_id)
      loop.request_lifecycle:acquire(request_id, "turn:lead-live", session_id)
      loop.state.current_turn = { run_id = "lead-live", request_ids = { request_id } }
      loop.state.conversation_id = "lead-conversation"
      assert_eq(agentic_loop.current_request_ids()[1], request_id)

      feed("tool-gate", { kind = "lead-workflow.tool.invoke", id = "operator-apply", name = "mag-apply",
        operator_ingress = true, approval_policy = "Default",
        args = { file = "operator-apply.mag", content = READ_ONLY_MAG } })
      local load = assert(find_call(decode_calls(), function(c) return c.body.kind == "mag.load" end))
      assert_eq(lw.cancel_request(request_id), 0, "lead request cancellation cannot invalidate operator compilation")
      feed("mag", { kind = "mag.loaded", in_reply_to = load.body.id, hash = "sha256:operator",
        factory_contracts = factory_contracts(), artifact = program({ agent("operator-child", "Default") }) })
      assert_eq(gate.answers["operator-apply"].decision, "safe", "explicit operator ingress admits Default agents")
      local execute = assert(find_call(decode_calls(), function(c) return c.body.kind == "mag.execute" end))
      local run_id = execute.body.run_id
      assert_eq(execute.body.session_id, session_id, "operator execution remains in its session")
      assert_eq(execute.body.parent_run_id, nil, "operator ingress does not borrow a parent run")
      assert_eq(execute.body.conversation_id, nil, "operator ingress does not borrow the lead conversation")
      assert_eq(request.obligations["run:" .. run_id], nil, "operator runs do not hold lead obligations")
      assert_eq(tool_result("operator-apply").body.output.run_id, run_id, "the operator gets its own run handle")
      if status ~= "rejected" then feed("mag", { kind = "mag.run_started", run_id = run_id }) end
      assert_eq(lw.cancel_request(request_id), 0, "lead request cancellation cannot interrupt an operator run")

      _test.calls_clear()
      local terminal
      if status == "rejected" then
        terminal = { kind = "mag.error", in_reply_to = run_id, message = "execute rejected" }
      else
        terminal = { kind = "mag.run_result", run_id = run_id, status = status,
          persisted = true, output_path = "/operator/output.json", result = { text = "operator result" } }
      end
      local registry = lw._internals.run_registry
      local phase = registry:get(run_id).phase
      -- Unit-level receiver inputs; no NCP or process injection.
      lw.receive_msg(make_entry("step", terminal, "other-peer"))
      assert_eq(registry:get(run_id).phase, phase, "another peer cannot settle the operator run")
      lw.receive_msg(make_entry("other-peer", terminal, "mag"))
      assert_eq(registry:get(run_id).phase, phase, "the MAG label alone cannot settle the operator run")
      assert_eq(#decode_calls(), 0, "an unauthorized terminal produces no output")

      local origin = status == "completed" and "step" or "mag"
      lw.receive_msg(make_entry(origin, terminal, "mag"))
      local block = assert(find_call(decode_calls(), function(c)
        return c.body.kind == "chat.graph_result.append" and c.body.run_id == run_id
      end))
      assert_eq(block.body.status, status == "completed" and "success" or "failed")
      if status == "completed" then
        assert_eq(block.body.output, "output_path: /operator/output.json")
      end
      invoke_tool("operator-await", "mag-await", { run_id = run_id })
      local awaited = assert(tool_result("operator-await")).body
      if status == "completed" then
        assert_eq(awaited.output.result.text, "operator result", "await returns the operator result")
      else
        assert_true(type(awaited.error) == "string", "await returns the operator failure")
      end
      assert_eq(request.outcome, nil, "operator termination cannot set the lead request outcome")
      assert_eq(request.completed, false, "operator termination cannot complete the lead request")
      assert_eq(#loop.state.deferred_queue, 0, "operator result does not queue a fresh lead turn")
      assert_eq(find_call(decode_calls(), function(c)
        return c.body.kind == "mag.resume_actor" or c.body.kind == "mag.deferred_reply"
          or c.body.kind == "agentic_loop.request_completed"
      end), nil, "operator result is not routed to a model or the active request")
    end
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
    for _, spec in ipairs(lw._internals.tool_source.advertisement("tool-gate").tools) do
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

-- Owner-local async results remain isolated while root FIFO intake changes.
-- Reverse sibling completion order, duplicate terminals/receipts, and a dead
-- owner must never reroute a nested result to the root continuation.
do
  fresh()
  local registry = lw._internals.run_registry
  local parent = registry:mint_run_id()
  lw._internals.register_active_run(parent, {}, "terminal", "fifo-parent", "parent", sessions.current_id())
  local children = {}
  for i = 1, 2 do
    local child = registry:mint_run_id()
    children[i] = child
    lw._internals.register_active_run(child, {}, "terminal", "fifo-child-" .. i,
      "child-" .. i, sessions.current_id(), "opaque-dispatcher-" .. i,
      { run_id = parent, actor_id = "opaque-owner-" .. i, conversation_id = "owner-conversation-" .. i })
  end
  local root_deliveries = 0
  local original_relay = agentic_loop.relay_run_completion
  relay_completion = function() root_deliveries = root_deliveries + 1; return true end
  _test.calls_clear()
  for _, i in ipairs({ 2, 1 }) do
    local terminal = { kind = "mag.run_result", run_id = children[i], status = "completed", result = { text = "child-" .. i } }
    feed("mag", terminal); feed("mag", terminal)
  end
  local resumes = find_calls(decode_calls(), function(c) return c.body.kind == "mag.resume_actor" end)
  assert_eq(#resumes, 2, "each nested terminal is delivered once")
  for index, i in ipairs({ 2, 1 }) do
    local body = resumes[index].body
    assert_eq(body.run_id, parent)
    assert_eq(body.actor_id, "opaque-owner-" .. i)
    assert_eq(body.conversation_id, "owner-conversation-" .. i)
    feed("mag", { kind = "mag.actor_resumed", run_id = parent, actor_id = body.actor_id, accepted = true })
    feed("mag", { kind = "mag.actor_resumed", run_id = parent, actor_id = body.actor_id, accepted = true })
  end
  assert_eq(root_deliveries, 0, "neither sibling may spill into root context")
  assert_eq(find_call(decode_calls(), function(c) return c.body.kind == "chat.error.append" end), nil,
    "accepted owner deliveries do not show errors")
  relay_completion = original_relay
end

-- A crash leaves a dispatched run with no terminal result in the journal.
-- Resuming imports it as history only: the fresh MAG kernel never ran it and
-- the live registry never holds it, so mag-await answers at once instead of
-- waiting for a terminal that cannot come.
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

  invoke_tool("await-crashed", "mag-await", { run_id = run_id })
  local result = assert(tool_result("await-crashed"), "mag-await answers without a terminal result")
  assert_eq(result.body.error_code, "await_run_unknown")
  assert_eq(lw._internals.run_registry:get(run_id), nil, "history does not enter the live registry")
  assert_eq(next(lw._internals.run_registry.waiter_runs), nil, "nothing is left waiting")
  assert_eq(find_call(decode_calls(), function(c) return c.target == "mag" end), nil,
    "the old run is not sent to the fresh kernel")
end

-- Exercise import admission and retention independently of the live registry.
do
  local new_fold = function()
    return require("libs.lead-workflow.terminal-history").new(2, function() return "result" end)
  end
  local fold = new_fold()
  local seeding = false
  local function event(from, kind, body, target, origin)
    body.kind = kind
    local entry = { origin = origin or "step", target = target, historical = seeding or nil }
    local env = { type = "event", from = from, body = body }
    fold.observe(entry, env)
  end
  local function frame(kind, resume_id, request_id)
    event("sessions", kind, { session_id = "session", producer_id = "new", from_resume = true,
      from_import = true, resume_id = resume_id, request_id = request_id,
      operation = "resume", message = "rejected" })
  end
  -- The saved start of the engine that wrote the seeded rows.
  local function saved_start()
    event("sessions", "sessions.session_start", { session_id = "session", producer_id = "old" })
  end
  local function issue(id, from, session_id)
    event(from or "lead-workflow", "mag.execute", { id = id, run_id = id, run_name = id,
      principal = "subagent", session_id = session_id or "session" }, "mag")
  end
  local function start(id)
    event("mag", "mag.run_started", { run_id = id, run_name = id, principal = "subagent", session_id = "session",
      scope = "scope-" .. id, observation_seq = 1 })
  end
  local function dispatch(id, from, session_id)
    issue(id, from, session_id)
    start(id)
  end
  local function declare(id, seq, nodes, from, target, scope)
    event(from or "mag", "mag.nodes_declared", { run_id = id, observation_seq = seq, nodes = nodes, scope = scope }, target)
  end
  local function spawn(id, seq, actor)
    event("mag", "mag.actor_spawned", { run_id = id, observation_seq = seq, id = actor })
  end
  local function terminal(id, status, from, target, origin, reply)
    event(from or "mag", "mag.run_result", { run_id = id, in_reply_to = reply or id, status = status,
      result = "private", error = "private", output_path = "private" }, target, origin)
  end
  local function recent(live_count)
    return fold.recent("session", live_count or 0)
  end

  seeding = true
  saved_start()
  dispatch("mag-run-rejected")
  terminal("mag-run-rejected", "completed")
  seeding = false
  frame("sessions.session_start", "reject", "r")
  frame("sessions.resume_done", "reject", "wrong-request")
  assert_eq(#recent(), 0, "an uncorrelated end cannot adopt staged metadata")
  frame("sessions.transition_failed", "reject", "r")
  frame("sessions.resume_done", "reject", "r")
  assert_eq(#recent(), 0, "a rejected opening cannot publish its terminal rows")

  -- Another engine, another import.
  fold = new_fold()
  seeding = true
  saved_start()
  local first, second = "mag-run-first", "mag-run-second"
  local impostor = { { path = { "not-admitted" }, members = {} } }
  issue(first)
  declare(first, 2, impostor) -- a dispatch alone does not open observer scope
  start(first)
  declare(first, 2, impostor, "foreign")
  declare(first, 2, impostor, nil, "frontend")
  declare(first, 2, impostor, nil, nil, "scope-elsewhere")
  declare(first, 2, { { path = { "authored" }, members = {} } })
  declare(first, 2, impostor) -- duplicate sequence
  declare(first, 3, { { path = { "authored", "child" }, members = { "internal-runtime" } } })
  spawn(first, 4, "internal-runtime")
  event("mag", "mag.actor_killed", { run_id = first, observation_seq = 5, id = "internal-runtime", reason = "modification" })
  event("mag", "mag.run_complete", { run_id = first, observation_seq = 6 })
  declare(first, 7, impostor) -- no declaration after settlement
  dispatch(second)
  spawn(second, 2, "legacy-runtime") -- no labels: do not infer them from an actor ID
  dispatch("mag-run-third")
  dispatch("mag-run-foreign", "mag")
  terminal("mag-run-foreign", "completed")
  dispatch("mag-run-other-session", nil, "other")
  terminal("mag-run-other-session", "completed")
  dispatch("mag-run-unfinished")
  terminal("mag-run-third", "killed")
  terminal("mag-run-first", "killed", "wrong-owner")
  terminal("mag-run-first", "killed", nil, "targeted")
  terminal("mag-run-first", "killed", nil, nil, "mag")
  terminal("mag-run-first", "killed", nil, nil, nil, "mag-run-second")
  terminal("mag-run-second", "failed")
  terminal("mag-run-first", "completed")
  dispatch("mag-run-third") -- evicted duplicates do not reacquire a slot
  terminal("mag-run-third", "completed")
  terminal("mag-run-first", "killed")
  seeding = false
  assert_eq(#recent(), 0, "seeded rows alone are not an accepted opening")
  frame("sessions.session_start", "resume", "r")
  frame("sessions.resume_done", "resume", "r")
  local rows = recent()
  assert_eq(#rows, 2, "bound counts distinct terminal runs only")
  assert_eq(rows[1].run_id, "mag-run-first", "display follows dispatch order")
  assert_eq(rows[1].terminal_status, "completed", "first valid terminal wins")
  local nodes = rows[1].logical_nodes
  assert_eq(#nodes, 2, "only the started run's ordered broadcast declarations are admitted")
  assert_eq(table.concat(nodes[1].path, "/"), "authored")
  assert_eq(table.concat(nodes[2].path, "/"), "authored/child")
  assert_eq(nodes[1].status, "killed")
  assert_eq(nodes[2].status, "killed")
  assert_eq(nodes[1].display_count, 1, "composite counts its direct logical child")
  assert_eq(nodes[2].display_count, 1, "leaf counts its one runtime member")
  assert_eq(nodes[2].members, nil)
  assert_eq(rows[1].nodes, nil)
  assert_eq(rows[1].result, nil)
  assert_eq(rows[2].run_id, "mag-run-second", "eviction follows settlement order")
  assert_eq(#rows[2].logical_nodes, 0, "without a declaration, restore only the terminal header")
  assert_eq(#fold.recent("other", 0), 0)
  assert_eq(recent(1)[1].run_id, "mag-run-first", "live terminals consume the same bound")
  assert_eq(#recent(2), 0)
  event("sessions", "sessions.session_end", { session_id = "session", producer_id = "new" })
  assert_eq(#recent(), 0, "session end clears historical visibility")
end
