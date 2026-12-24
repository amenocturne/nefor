-- Defining a tool, and the source that offers tools and answers their calls.
local tool = require("libs.tool")
local T = dofile(_repo_root .. "/tests/lua/conversation-manager/harness.lua")
local eq, json = T.eq, nefor.json

local sent = {}
local refuse -- the kinds that the bus doesn't take
nefor.engine.send = function(payload)
  local message = json.decode(payload)
  if refuse and refuse[message.body.kind] then error("invalid_framing") end
  sent[#sent + 1] = message.body
end

local function has(text, part)
  if not tostring(text):find(part, 1, true) then error(("expected %q in: %s"):format(part, tostring(text)), 2) end
end

-- What was sent last about a call.
local function last(kind, id)
  for i = #sent, 1, -1 do
    if sent[i].kind == kind and sent[i].id == id then return sent[i] end
  end
  return {}
end
local function result(id) return last("tool.result", id) end
local function prepared(id) return { last("tool.prepared", id).decision, last("tool.prepared", id).reason } end

local DISPLAY = { compact = { label = "echo" }, expanded = { label = "echo", fields = {} }, result = { kind = "content", fields = {} } }

-- The same decision and description under both policies.
local function both(decide, describe)
  local entry = { decide = decide, describe = describe or tool.nothing }
  return { ReadOnly = entry, Default = entry }
end

-- A tool that returns its text, with some of its fields different, or removed.
local REMOVE = {}
local function spec(fields)
  local value = {
    name = "echo", description = "Echo text.", display = DISPLAY, permission = "ReadOnly", approval = both("safe"),
    parameters = { type = "object", required = { "text" },
      properties = { text = { type = "string" }, times = { type = "integer", minimum = 1 } } },
    prepare = tool.nothing, execute = function(args, call) call.ok(args.text) end,
  }
  for key, field in pairs(fields or {}) do value[key] = field ~= REMOVE and field or nil end
  return value
end
local function source(name, ...)
  local tools = {}
  for i, fields in ipairs { ... } do tools[i] = tool.define(spec(fields)) end
  return tool.source { name = name, tools = tools }
end

-- === Definitions ===

for problem, fields in pairs { -- a mistake in one is told when the config starts, with the tool and the field
  ["name must be a non-empty string"] = { name = "" },
  ["`echo`: unknown field `access`"] = { access = "read" },
  ["description must be a string"] = { description = 3 },
  ["unsupported keyword `format`"] = { parameters = { type = "object", properties = { x = { type = "string", format = "uri" } } } },
  ["invalid display"] = { display = { compact = { label = "x" } } },
  ["permission must declare one of ReadOnly, Default"] = { permission = "missing" },
  ["execute must be a function"] = { execute = "nope" },
  ["validate must be a function"] = { validate = "nope" },
  ["cancel must be a function"] = { cancel = 1 },
  -- Nothing about a tool is implied.
  ["prepare is not defined; give a function, or tool.nothing"] = { prepare = REMOVE },
  ["prepare must be a function or tool.nothing"] = { prepare = "nope" },
  ["approval is not defined; it needs one entry for each approval policy (ReadOnly, Default)"] = { approval = REMOVE },
  ["approval does not define the Default policy"] = { approval = { ReadOnly = both("safe").ReadOnly } },
  ["approval names unknown approval policy `Rules`"] = { approval = { ReadOnly = both("safe").ReadOnly, Default = both("safe").Default, Rules = {} } },
  ["approval.ReadOnly.decide is not defined"] = { approval = both(nil) },
  ["approval.ReadOnly.decide: `approve` is not one of safe, unsure, denied"] = { approval = both("approve") },
  ["approval.ReadOnly.decide: `unsure` needs a reason"] = { approval = both("unsure") },
  ["approval.ReadOnly.describe must be a non-empty string or tool.nothing"] = { approval = both("safe", "") },
  ["approval.ReadOnly.describe is not defined; give text, or tool.nothing"] = { approval = { ReadOnly = { decide = "safe" }, Default = { decide = "safe" } } },
  ["approval.ReadOnly has unknown field `rules`"] = { approval = { ReadOnly = { decide = "safe", describe = tool.nothing, rules = {} }, Default = {} } },
} do
  local ok, err = pcall(tool.define, spec(fields))
  eq(ok, false, problem)
  has(err, problem)
end
for problem, action in pairs { ["valid permission"] = { permission = "typo" }, ["decide(arguments)"] = { permission = "ReadOnly" } } do
  action.name = "echo"
  local ok, err = pcall(tool.define_action, action, function() end)
  eq(ok, false)
  has(err, problem)
end

do -- a named set of tools can't have more than its policy allows, or a tool that isn't there
  local files = source("files", { name = "write", permission = "Default" }, { name = "node", workflow_only = true }, { name = "read" })
  local function check(policy, ...) return tool.validate_toolsets({ { name = "test", policy = policy, tools = { ... } } }, { files }) end
  for _, case in ipairs {
    { "from `files`: requires Default", "ReadOnly", "write" }, { "workflow-only tool `node`", "Default", "node" },
    { "unregistered tool `gone`", "Default", "gone" }, { "repeats tool `read`", "Default", "read", "read" }, { "needs a declared policy", nil, "read" },
  } do
    local ok, err = check(table.unpack(case, 2, 4))
    eq(ok, nil, case[1])
    has(err.message, case[1])
  end
  eq(check("Default", "read", "write"), { required_tools = { "read", "write" }, tool_sources = { files = { "read", "write" } } })
end

-- === What the gate and the model are told ===

do -- the whole definition, and lists stay lists when they are empty
  local gate = tool.actor { gate = "gate", source = source("files", {
    context = { folders = {} }, execution = { kind = "routed" }, approval = both("safe", "Says no."),
    parameters = { type = "object", properties = {}, required = {} },
  }) }
  gate.receive_msg { origin = "plugin", payload = json.encode { from = "gate", body = { kind = "gate.hello" } } }
  local advertised = sent[#sent]
  eq({ advertised.kind, advertised.source, #advertised.tools }, { "gate.tools.advertise", "files", 1 })
  local offered = advertised.tools[1]
  eq({ offered.name, offered.description, offered.execution, offered.display.compact.label, offered.policy_descriptions },
    { "echo", "Echo text.", { kind = "routed" }, "echo", { ReadOnly = "Says no.", Default = "Says no." } })
  local parameters = json.encode(offered.parameters)
  has(parameters, '"required":[]')
  has(parameters, '"properties":{}')
  gate.receive_msg { origin = "step", payload = json.encode { from = "gate",
    body = { kind = "files.tool.invoke", id = "actor", name = "echo", args = {} } } }
  eq(result("actor").kind, "tool.result")
end

do -- what a tool says for one policy is added to its description once, for the agents that have it
  local described = tool.define(spec { approval = { ReadOnly = { decide = "safe", describe = "Says no." }, Default = { decide = "safe", describe = tool.nothing } } })
  eq({ described.describe("ReadOnly"), described.describe("Default") }, { "Says no.", nil })
  local registered = {
    write = { name = "write", owner = "files", description = "Writes.", execution = { kind = "routed" }, policy_descriptions = { ReadOnly = "Not for you." } },
    read = { name = "read", owner = "files", description = "Reads." },
  }
  local names = { "read", "write", "gone" }
  local specs = tool.request_tool_specs(names, registered, nil, "ReadOnly")
  eq(specs, { { name = "write", owner = "files", description = "Writes.\n\nNot for you.", execution = { kind = "routed" } } })
  eq(registered.write.description, "Writes.")
  eq(#tool.request_tool_specs(names, registered, nil, "Default"), 0)
  eq(#tool.request_tool_specs({ "read" }, registered, nil, "ReadOnly"), 0)
  local own = { { name = "write", description = "The request's own." } }
  eq(tool.request_tool_specs(names, registered, own, "ReadOnly"), own)
  local none, err = tool.request_tool_specs(names, registered, nil, nil)
  eq(none, nil)
  has(err, "the request names no approval policy")
end

do -- a description can depend on the request, except in what is offered to all
  local own = tool.define(spec { description = function(request) return "schema: " .. request.schema end })
  eq(own.spec({ schema = "S" }).description, "schema: S")
  eq(pcall(tool.source, { name = "x", tools = { own } }), false)
end

-- === Calls ===

do -- wrong arguments never reach the tool, and the model reads what is wrong
  local reached = {}
  local files = source("files", {
    validate = function(args)
      if args.text == ".hidden" then return "argument `text` must not start with a dot" end
    end,
    prepare = function() reached[#reached + 1] = "prepare" end,
    approval = both(function() reached[#reached + 1] = "decide"; return "safe" end),
    execute = function(args, call) reached[#reached + 1] = "execute"; call.ok(args.text) end,
  })
  for i, case in ipairs {
    { { text = "hi", extra = true }, "echo: unknown argument `extra`; accepted arguments: text, times" },
    { nil, "echo: missing required argument `text`" },
    { { text = "x", times = 0 }, "echo: argument `times` must be at least 1, got 0" },
    { { text = ".hidden" }, "echo: argument `text` must not start with a dot" },
  } do
    for _, kind in ipairs { "prepare", "invoke" } do
      files.receive { kind = "files.tool." .. kind, id = kind .. i, name = "echo", args = case[1], approval_policy = "Default" }
      eq(result(kind .. i).error, case[2])
    end
  end
  eq(reached, {})
  files.receive { kind = "files.tool.invoke", id = "fine", name = "echo", args = { text = "hi" } }
  eq({ result("fine").output, reached }, { "hi", { "execute" } }, "a workflow asks for no decision first")
end

do -- one that the agent doesn't have is answered like one that doesn't exist, with those it has
  local files = source("files", { name = "write", execute = function() error("not allowed") end }, { name = "read" }, { name = "list" })
  for i, case in ipairs {
    { "bash", nil, "unknown tool `bash`; available tools: write, read, list" },
    { "write", { "list", "elsewhere", "read", "list" }, "unknown tool `write`; available tools: list, read" },
    { "read", {}, "unknown tool `read`; no tools are available" },
  } do
    files.invoke { id = "unknown" .. i, name = case[1], args = { text = "x" }, allowlist = case[2] }
    eq(result("unknown" .. i).error, case[3])
  end
  files.invoke { id = "allowed", name = "read", args = { text = "x" }, allowlist = { "read" } }
  eq(result("allowed").output, "x")
end

do -- one can end later, say something meanwhile, and be cancelled
  local open, cancelled
  local files = source("files", { execute = function(_, call) open = call end, cancel = function(call) cancelled = call.id end },
    { name = "failing", execute = function(_, call) call.err("file unavailable") end },
    { name = "raising", execute = function() error("a mistake in it", 0) end })
  files.invoke { id = "later", name = "echo", args = { text = "x" }, invocation = { run_id = "r" } }
  eq({ open.request.invocation.run_id, open.settled(), result("later") }, { "r", false, {} })
  open.stream("stdout", "chunk", { skipped_bytes = 3 })
  eq({ last("tool.stream", "later").text, last("tool.stream", "later").skipped_bytes }, { "chunk", 3 })
  open.ok("done", { completion_delivery = "async" })
  open.err("too late")
  eq({ result("later").output, result("later").error, result("later").completion_delivery, open.settled() }, { "done", nil, "async", true })

  files.invoke { id = "stopped", name = "echo", args = { text = "x" } }
  eq(files.receive { kind = "files.tool.cancel", id = "stopped" }, true)
  open.ok("too late")
  eq({ cancelled, result("stopped") }, { "stopped", {} })
  eq(files.receive { kind = "files.tool.cancel", id = "stopped" }, false)
  files.invoke { id = "failed", name = "failing", args = { text = "x" } }
  eq(result("failed").error, "file unavailable")
  files.invoke { id = "raised", name = "raising", args = { text = "x" } }
  eq(result("raised").error, "raising: `execute` failed: a mistake in it")
end

for _, kind in ipairs { "tool.prepared", "tool.stream", "tool.result" } do -- the bus doesn't take what it says, such as half a character: the call still ends
  local files = source("files", { execute = function(args, call)
    if kind == "tool.stream" then call.stream("stdout", "\xff") else call.ok(args.text) end
  end })
  local tries = 0
  refuse = setmetatable({}, { __index = function(_, sending)
    if sending ~= kind then return false end
    tries = tries + 1
    return tries == 1
  end })
  files.receive { kind = "files.tool." .. (kind == "tool.prepared" and "prepare" or "invoke"), id = kind, name = "echo",
    args = { text = "x" }, approval_policy = "Default" }
  refuse = nil
  eq({ result(kind).error, result(kind).error_code }, { "files: response could not be published", "output_rejected" }, kind)
end

-- === May it run? ===

do -- prepare, then the decision for the caller's policy, and the run when the gate says so
  local order = {}
  local function decide(policy)
    return function(args, call)
      order[#order + 1] = policy .. " decides on " .. call.note
      if args.text ~= "fine" then return args.text, "because" end
      return "safe"
    end
  end
  local files = source("files", {
    prepare = function(args, call) call.note = args.text end,
    approval = { ReadOnly = { decide = decide("ReadOnly"), describe = tool.nothing }, Default = { decide = decide("Default"), describe = tool.nothing } },
    execute = function(args, call) order[#order + 1] = "runs with " .. call.note; call.ok(args.text) end,
  })
  local function ask(id, text, policy)
    files.receive { kind = "files.tool.prepare", id = id, name = "echo", args = { text = text }, approval_policy = policy }
  end
  ask("a", "fine", "ReadOnly")
  eq({ order, prepared("a"), result("a") }, { { "ReadOnly decides on fine" }, { "safe" }, {} })
  files.receive { kind = "files.tool.invoke", id = "a", name = "echo", args = { text = "changed by the person" } }
  eq({ order[2], result("a").output }, { "runs with fine", "changed by the person" })
  for _, decision in ipairs { "denied", "unsure" } do
    ask(decision, decision, "Default")
    eq(prepared(decision), { decision, "because" })
  end
  ask("dropped", "fine", "Default")
  eq(files.receive { kind = "files.tool.cancel", id = "dropped" }, true)
  eq(result("dropped"), {})
end

do -- a fixed decision, one that takes longer, and one that can't be made: that is an error, never a yes
  local open
  local files = source("files", { name = "later", approval = both(function(_, call) open = call; return tool.deferred end) },
    { name = "fixed", approval = both({ "denied", "it writes" }) },
    { name = "fails", prepare = function(_, call) call.err("no such file") end, approval = both(function() error("too late") end) },
    { name = "early", prepare = function(_, call) call.ok("done") end },
    { name = "offline", approval = both(function() return nil, "the classifier is unavailable" end) },
    { name = "wrong", approval = both(function() return "approve" end) },
    { name = "silent", approval = both(function() end) },
    { name = "unexplained", approval = both(function() return "denied" end) },
    { name = "raises", approval = both(function() error("no such folder", 0) end) })
  local function ask(name, policy) files.receive { kind = "files.tool.prepare", id = name, name = name, args = { text = "x" }, approval_policy = policy } end
  ask("later", "Default")
  eq(prepared("later"), {})
  open.decided("unsure", "still thinking")
  open.decided("safe")
  eq(prepared("later"), { "unsure", "still thinking" })
  ask("fixed", "Default")
  eq(prepared("fixed"), { "denied", "it writes" })
  local INVALID = ": this call could not be decided: its Default decision is invalid: "
  for name, problem in pairs {
    fails = "no such file", early = "early: a call can only succeed from execute",
    offline = "offline: this call could not be decided: the classifier is unavailable",
    wrong = "wrong" .. INVALID .. "`approve` is not one of safe, unsure, denied",
    silent = "silent" .. INVALID .. "it gives no result", unexplained = "unexplained" .. INVALID .. "`denied` needs a reason",
    raises = "raises: this call could not be decided: `approval.Default.decide` failed: no such folder",
  } do
    ask(name, "Default")
    eq({ result(name).error, prepared(name) }, { problem, {} })
  end
  ask("fixed", nil)
  has(result("fixed").error, "no approval policy `nil`; the caller must state one of ReadOnly, Default")

  local decide = tool.decision { files }
  eq({ decide("fixed", "Default", {}) }, { "denied", "it writes" })
  eq({ select(2, decide("nowhere", "Default", {})) }, { "no tool `nowhere` defines what this capability means" })
end
