-- The tools that only read: `skill`, `discover_instruction_files`, and what a
-- config adds.
local eq, json = dofile(_repo_root .. "/tests/lua/conversation-manager/harness.lua").eq, nefor.json
local build = require("libs.read-only-tools").build
local tool = require("libs.tool")

local ROOT = nefor.fs.data_root()
local function write(path, text)
  assert(nefor.fs.mkdir_p(ROOT .. "/" .. path:match("^(.*)/")))
  local file <close> = assert(io.open(ROOT .. "/" .. path, "w"))
  file:write(text)
end
write("skills/review/skill.md", "How to review.\n")
write("skills/empty/skill.md", "")
write("project/AGENTS.md", "Rules.")
write("project/nested/CLAUDE.md", "More rules.")

local sent
nefor.engine.send = function(payload) sent[#sent + 1] = json.decode(payload).body end

local function start(options)
  options.gate, options.skills_dir, options.instruction_cwd = "gate", ROOT .. "/skills", ROOT .. "/project"
  sent = {}
  local actor = build(options)
  local self = {}
  function self.hears(from, body)
    actor.receive_msg { origin = "step", payload = json.encode { type = "event", from = from, body = body } }
    return sent[#sent]
  end
  -- What the tool answers, or the last message when it doesn't yet.
  function self.call(name, args) return self.hears("gate", { kind = "read-only-tools.tool.invoke", id = "call", name = name, args = args }) end
  self.offers = {}
  for i, offered in ipairs(self.hears("gate", { kind = "gate.hello" }).tools) do self.offers[i] = offered.name end
  return self
end

local function custom(name)
  local anyone = { decide = "safe", describe = tool.nothing }
  return tool.define { name = name, description = "Says it back.", permission = "ReadOnly", approval = { ReadOnly = anyone, Default = anyone },
    parameters = { type = "object", properties = { value = { type = "string" } } }, display = require("nefor.tool_display").generic(name),
    prepare = tool.nothing, execute = function(args, call) call.ok(args.value) end }
end

do -- a config gets the tools that it names, and its own
  eq(start({}).offers, {})
  local tools = start { include = { "skill" }, extra_tools = { custom("echo") } }
  eq(tools.offers, { "skill", "echo" })
  eq(tools.call("echo", { value = "x" }).output, "x")
  for problem, options in pairs {
    ["there is no tool 'gone' to include"] = { gate = "gate", include = { "gone" } },
    ["tool `skill` is defined twice"] = { gate = "gate", include = { "skill" }, skills_dir = "/skills", extra_tools = { custom("skill") } },
    ["skill needs skills_dir"] = { gate = "gate", include = { "skill" } },
    ["discover_instruction_files needs instruction_cwd"] = { gate = "gate", include = { "discover_instruction_files" } },
    ["discover_instruction_files needs instruction_actions"] = { gate = "gate", include = { "discover_instruction_files" }, instruction_cwd = "/" },
    ["discover_instruction_files needs most_instruction_files"] = { gate = "gate", include = { "discover_instruction_files" }, instruction_cwd = "/",
      instruction_actions = "actions" },
  } do
    local ok, err = pcall(build, options)
    assert(not ok and tostring(err):find(problem, 1, true), tostring(err))
  end
end

do -- one skill, or several, of which some may not be there
  local tools = start { include = { "skill" } }
  local function skill(name) return tools.call("skill", { name = name }) end
  for _, name in ipairs { "review", "review.md", "review/skill.md" } do eq(skill(name).output, "How to review.\n") end
  assert(skill("gone").error:find("/skills/gone/skill.md", 1, true))
  assert(skill("empty").error:find("empty skill at", 1, true))
  local several = skill({ "review", "gone" }).output
  assert(several:find("^%-%-%- skill: review %-%-%-\nHow to review%.\n\n\n%-%-%- skill: gone %-%-%-\n%[error: ") , several)
  eq(skill({}).error, "skill: name must list at least one skill")
  eq(skill(3).error, "skill: argument `name` must be exactly one of: string or array of string, got integer")
end

do -- instruction files of the repository, which git finds. It is asked through the actions
  local tools = start { include = { "discover_instruction_files" }, instruction_actions = "actions", most_instruction_files = 50 }
  local function discover(args, answer)
    local asked = tools.call("discover_instruction_files", args)
    if asked.kind ~= "action.request" then return asked end
    eq(asked.operation, "git_worktree_root")
    answer = answer(asked.args.directory)
    answer.kind, answer.id, answer.caller = "action.result", asked.id, "read-only-tools"
    return tools.hears("actions", answer)
  end
  local function no_git() error("git was asked") end

  local result = discover({ path = "nested/CLAUDE.md" }, function(folder)
    eq(folder, ROOT .. "/project/nested")
    return { output = { ok = true, root = ROOT .. "/project" } }
  end)
  eq(result.output, "Instruction files for " .. ROOT .. "/project\nstatus: all files shown\n\n- AGENTS.md\n- nested/CLAUDE.md")
  result = discover({ path = "nested" }, function() return { output = { ok = false, error = { operation = "root", kind = "no-worktree", message = "" } } } end)
  eq(result.output, "Instruction files for " .. ROOT .. "/project/nested\nstatus: all files shown\n\n- CLAUDE.md")
  assert(discover({ scope = "subfolders" }, no_git).output:find("nested/CLAUDE.md", 1, true))

  for code, answer in pairs {
    git_query = { output = { ok = false, error = { operation = "root", kind = "git-failed", message = "Cannot change directory" } } },
    peer_unavailable = { error = "Action backend is not ready", error_code = "backend_unavailable" },
    transport = { error = "refused" },
  } do
    result = discover({}, function() return answer end)
    eq({ result.error_code, result.output }, { code, nil })
  end
end
