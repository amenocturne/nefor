-- The lead-workflow actor among those it talks to. The lead's loop is real and
-- hears the same messages; the test speaks for the tool gate, MAG and the person.
--
--   local call = T.apply("inspect.mag")      the gate prepares the call, MAG compiles it, the gate runs it
--   T.ended(call.run_id, "completed", ...)   MAG says how it ended
--   call.result()                            what the agent got
package.path = _repo_root .. "/plugins/mag/lua/mag-kernel/?.lua;" .. _repo_root .. "/plugins/tool-gate/lua/?.lua;"
  .. package.path
local json = nefor.json

local T = { session_id = "session", sessions_root = nefor.fs.data_root() .. "/sessions" }
local workflow, loop
local log, read = {}, 0 -- every message sent since T.clear, and how many of them were heard
local compiled_requests = {} -- what MAG was asked to compile and has answered

function T.eq(actual, expected, message)
  if actual ~= expected then
    error(("%s\n  expected: %s\n  actual:   %s"):format(message or "values differ", tostring(expected), tostring(actual)), 2)
  end
end

-- The same for tables.
function T.same(actual, expected, message)
  if not require("libs.conversation-manager.domain").equal(actual, expected) then
    error(("%s\n  expected: %s\n  actual:   %s"):format(message or "values differ", json.encode(expected), json.encode(actual)), 2)
  end
end

function T.has(text, part)
  if type(text) ~= "string" or not text:find(part, 1, true) then
    error(("expected %q in: %s"):format(part, tostring(text)), 2)
  end
end

-- === The bus ===

nefor.engine = {
  now = function() return "2026-05-08T00:00:00.000Z" end,
  send = function(payload, target)
    local message = json.decode(payload)
    log[#log + 1] = { from = message.from, body = message.body, target = target, payload = payload }
    return true
  end,
}

local function hear()
  while read < #log do
    read = read + 1
    local row = log[read]
    if not row.target then
      local entry = { origin = "step", payload = row.payload }
      loop.receive_msg(entry)
      workflow.receive_msg(entry)
    end
  end
end

function T.say(from, body)
  hear()
  local entry = { origin = "step", payload = json.encode { type = "event", from = from, body = body } }
  loop.receive_msg(entry)
  workflow.receive_msg(entry)
  hear()
end

function T.mag(kind, body)
  body.kind = "mag." .. kind
  T.say("mag", body)
end

-- The messages of one kind, and the last of them.
function T.all(kind)
  hear()
  local found = {}
  for _, row in ipairs(log) do
    if row.body.kind == kind then found[#found + 1] = row.body end
  end
  return found
end

function T.last(kind)
  local found = T.all(kind)
  return found[#found]
end

function T.kinds()
  hear()
  local kinds = {}
  for i, row in ipairs(log) do kinds[i] = row.body.kind end
  return kinds
end

function T.clear()
  hear()
  log, read = {}, 0
end

-- === Time ===

local real_time, clock = os.time, 1000
os.time = function(at) return at and real_time(at) or clock end ---@diagnostic disable-line: duplicate-set-field
function T.wait(seconds) clock = clock + seconds end

local timers
nefor.process = { after = function(delay_ms, run) timers[#timers + 1] = { delay_ms = delay_ms, run = run } end }

-- Runs what was put off by this long: 3 s for a receipt, 30 s for a stop.
function T.after(seconds)
  local due = timers
  timers = {}
  for _, timer in ipairs(due) do
    if timer.delay_ms == seconds * 1000 then timer.run() else timers[#timers + 1] = timer end
  end
  hear()
end

-- === Compiled programs ===

-- MAG's own rules for each kind of node, with those of the example config.
T.approvals = {}
for _, path in ipairs { "/plugins/mag/src/graph/structural-nodes.json",
    "/examples/nefor-agent/nodes/declarations.json", "/plugins/mag/tests/fixtures/test-nodes.json" } do
  local file = assert(io.open(_repo_root .. path))
  for _, declaration in ipairs(json.decode(file:read("*a"))) do
    assert(require("node-approval").validate(declaration) == nil, declaration.name)
    T.approvals["nefor.factory." .. declaration.name] = declaration.approval
  end
  file:close()
end

local function packed(value) return { ["$mag"] = "packed-value", value = value } end
T.packed = packed

-- `nodes`: { id, factory, params }. `templates`: { id, nodes }, whose nodes can
-- have the names of parameters that are filled in while the workflow runs.
function T.program(nodes, templates, tree)
  local actors, operations = {}, {}
  for i, node in ipairs(nodes) do
    actors[i] = { id = node[1], factory = "nefor.factory." .. node[2], params = packed(node[3] or {}) }
  end
  for i, template in ipairs(templates or {}) do
    local made = {}
    for k, node in ipairs(template[2]) do
      local bindings = {}
      for _, name in ipairs(node[4] or {}) do bindings[#bindings + 1] = { path = { name }, value = "item" } end
      made[k] = { slot = node[1], factory = "nefor.factory." .. node[2], params = packed(node[3] or {}),
        parameter_bindings = bindings }
    end
    operations[i] = { id = template[1], on = {}, captures = {}, expressions = {},
      template = { actors = made, messages = {} } }
  end
  return { format = "nefor.mag", version = 4, kind = "program", program = {
    initial = { types = {}, actors = actors, routes = {}, messages = {}, nodes = tree or {}, kills = {},
      result = { from = { type = {}, type_id = "text", leaves = { { port = {}, steps = {} } }, through = {} } } },
    operations = operations,
  } }
end

T.READER = T.program { { "worker.llm", "llm", { system = "Answer the task.", tools = { "read_file" } } } }

-- The tree of an agent as `nefor.llm` declares it, under the nodes named in `above`.
function T.agent_tree(id, above)
  local function path(...) return table.move({ ... }, 1, select("#", ...), #above + 1, { table.unpack(above) }) end
  above = above or {}
  return { path = path(id), members = {} }, { path = path(id, "llm"), members = { id .. ".llm" } },
    { path = path(id, "run-tool"), members = { id .. ".run-tool" } }
end

-- === Who calls, and the tool gate ===

-- As MAG stamps the call of an agent. The lead's workflow is `chat-run`.
function T.lead() return { principal = "lead", run_id = "chat-run", actor_id = "lead.run-tool" } end
function T.worker(run_id, actor_id) return { principal = "subagent", run_id = run_id, actor_id = actor_id or "worker.run-tool" } end

local calls = 0
-- The message with which the gate passes on a call of `by`.
function T.call_message(name, args, by, policy)
  calls = calls + 1
  local id = "call-" .. calls
  by = by or T.lead()
  return { kind = "lead-workflow.tool.invoke", id = id, name = name, args = args, approval_policy = policy or "Default",
    caller_id = "scope/" .. id, from = by.actor_id, invocation = {
      session_id = T.session_id, principal = by.principal, run_id = by.run_id, actor_id = by.actor_id,
      run_scope = "scope", capability_id = "scope/" .. id, conversation_id = by.actor_id .. ":conversation",
      creator_policy = policy or "Default", deferred_reply = by.principal == "subagent" or nil } }
end

local function result_of(id)
  return function()
    for _, body in ipairs(T.all("tool.result")) do if body.id == id then return body end end
  end
end

function T.call(name, args, by)
  local message = T.call_message(name, args, by)
  T.say("tool-gate", message)
  return { id = message.id, capability_id = message.caller_id, result = result_of(message.id) }
end

function T.cancel(call) T.say("tool-gate", { kind = "lead-workflow.tool.cancel", id = call.id }) end

-- What the tool answers at once: its output, or an error.
function T.ask(name, args, by)
  local result = assert(T.call(name, args, by).result(), name .. " did not answer")
  return result.output or result.error
end

-- The compile MAG was asked for last and has not answered. The lead's own
-- program is not of interest here.
function T.compiling()
  local found
  for _, kind in ipairs { "mag.load", "mag.build" } do
    for _, request in ipairs(T.all(kind)) do
      if request.entry ~= "mag/lead.mag" and not compiled_requests[request.id] then found = request end
    end
  end
  return found
end

function T.compiled(program, approvals)
  local request = assert(T.compiling(), "nothing is being compiled")
  compiled_requests[request.id] = true
  T.mag("loaded", { in_reply_to = request.id, hash = "sha256:compiled", artifact = program or T.READER,
    factory_approvals = approvals or T.approvals })
end

function T.not_compiled(message)
  local request = assert(T.compiling(), "nothing is being compiled")
  compiled_requests[request.id] = true
  T.mag("error", { in_reply_to = request.id, message = message })
end

-- A mag-apply as far as the gate's decision. `prepared` is what the gate got.
-- `options`: by, policy, args, program, approvals.
function T.prepare(file, options)
  options = options or {}
  local message = T.call_message("mag-apply", options.args or { file = file, content = "source" }, options.by, options.policy)
  message.kind = "lead-workflow.tool.prepare"
  T.say("tool-gate", message)
  local call = { id = message.id, capability_id = message.caller_id, message = message, result = result_of(message.id) }
  if call.result() then return call end
  call.compile = T.compiling()
  T.compiled(options.program, options.approvals)
  for _, body in ipairs(T.all("tool.prepared")) do if body.id == call.id then call.prepared = body end end
  return call
end

-- The gate runs it, whatever it was told.
function T.run(call)
  local before = #T.all("mag.execute")
  call.message.kind = "lead-workflow.tool.invoke"
  T.say("tool-gate", call.message)
  local started = T.all("mag.execute")
  call.execute = #started > before and started[#started] or nil
  call.run_id = call.execute and call.execute.run_id
  return call
end

-- Starts a workflow. The call still waits: it may be quick.
function T.apply(file, options)
  return T.run(T.prepare(file, options))
end

-- Starts one that isn't quick, so the call has its receipt.
function T.start(file, options)
  local call = T.apply(file, options)
  T.after(3)
  T.eq(call.result().output.status, "executing")
  return call
end

function T.ended(run_id, status, fields)
  local body = fields or {}
  body.run_id, body.status = run_id, status
  T.mag("run_result", body)
end

-- What the lead is told of a workflow.
function T.told_lead(run_id)
  for _, body in ipairs(T.all("workflow.ended")) do
    if body.run_id == run_id and body.for_lead then return require("nefor.mag_result_text").format_deferred(body) end
  end
end

-- === The lead's turn ===

-- Begins the lead's turn for a request. `answer` ends it, as MAG and the
-- conversation report it.
function T.lead_turn(request_id)
  loop.submit("lead task", { submission_id = request_id })
  local conversation_id = T.last("conversation.active.set").conversation_id
  T.mag("loaded", { in_reply_to = T.last("mag.load").id, hash = "sha256:lead" })
  local run_id = T.last("mag.execute").run_id
  T.mag("run_started", { run_id = run_id })
  local begin = T.last("mag.host.input").packet.value.value
  T.clear()
  return { answer = function(text)
    local function change(fields)
      fields.turn_id = begin.turn_id
      T.say("conversation-manager", { kind = "conversation.projection.delta", conversation_id = conversation_id, change = fields })
    end
    local messages = { begin.messages[1] }
    for _, input in ipairs(T.all("mag.host.input")) do
      for _, message in ipairs(input.packet.value.value.messages or {}) do messages[#messages + 1] = message end
    end
    for _, message in ipairs(messages) do
      change { kind = "message_completed", message = { delivery_id = message.delivery_id.value } }
    end
    change { kind = "turn_completed" }
    T.mag("host.outcome", { run_id = run_id, port = "turns", packet = { occurrence = begin.occurrence,
      value = { constructor = "Settled", value = { constructor = "Ok", value = text } } } })
  end }
end

-- === A new session ===

T.MODEL = { provider = "provider", model = "model", compaction_policy = { kind = "Disabled" } }

function T.options(extra)
  local options = {
    tool_gate = "tool-gate", sessions_root = T.sessions_root,
    current_session_id = function() return T.session_id end,
    resolve_model_snapshot = function() return T.MODEL end,
    decide_capability = function() return "safe" end,
  }
  for name, value in pairs(extra or {}) do options[name] = value end
  return options
end

local sessions = 0
function T.fresh(settings)
  sessions = sessions + 1
  T.session_id = "session-" .. sessions
  timers = {}
  workflow = assert(require("libs.lead-workflow").new(T.options(settings)))
  loop = assert(require("libs.agentic-loop").new {
    current_session_id = function() return T.session_id end, sessions_root = T.sessions_root,
    provider = "provider", model = "model", login_message = "Log in.",
    lead_program = { source_dir = "/config", entry = "mag/lead.mag" },
    resolve_model_snapshot = function() return T.MODEL end,
  })
  T.workflow = workflow
  log, read = {}, 0
end

T.folders = assert(require("libs.mag-workspace").new { sessions_root = T.sessions_root })
function T.lead_folder() return T.folders.lead_workspace(T.session_id) end

function T.read_file(path)
  local file = assert(io.open(path, "r"))
  local text = file:read("*a")
  file:close()
  return text
end

return T
