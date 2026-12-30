-- The tools that only read: `skill`, `discover_instruction_files`, and what a
-- config adds.
local eq, json = require("tests.lua.eq"), nefor.json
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
local function capture(payload) sent[#sent + 1] = json.decode(payload).body end
nefor.engine.send = capture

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
    ["discover_instruction_files needs most_instruction_files"] = { gate = "gate", include = { "discover_instruction_files" }, instruction_cwd = "/" },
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

do -- instruction files of the repository, which git finds. The tool waits for it
  local tools = start { include = { "discover_instruction_files" }, most_instruction_files = 50, instruction_levels = 4 }
  local git
  local function start_git(options)
    git = options
    return {}
  end
  nefor.spawn = start_git
  local function call(args) return tools.call("discover_instruction_files", args) end
  local waiting = call({ path = "nested/CLAUDE.md" })
  assert(waiting == nil or waiting.kind ~= "tool.result", "it answers before git does")
  git.on_stdout(ROOT .. "/project")
  git.on_exit(0)
  eq(sent[#sent].output, "Instruction files for " .. ROOT .. "/project\nstatus: all files shown\n\n- AGENTS.md\n- nested/CLAUDE.md")

  call({})
  git.on_stderr("fatal: cannot change to '/x'")
  git.on_exit(128)
  eq({ sent[#sent].error_code, sent[#sent].output }, { "git_query", nil })
  assert(sent[#sent].error:find("cannot change to", 1, true), sent[#sent].error)

  local display = require("nefor.instruction_display")
  local format = display.format_discovery
  local function broken() error("cannot display the files", 0) end
  display.format_discovery = broken
  local before = #sent
  call({})
  git.on_stdout(ROOT .. "/project")
  local ok, err = pcall(git.on_exit, 0)
  display.format_discovery = format
  assert(not ok and err == "cannot display the files", tostring(err))
  assert(#sent == before + 1 and sent[#sent].kind == "tool.result")
  assert(sent[#sent].error:find(err, 1, true), sent[#sent].error)

  nefor.spawn = error
  assert(call({ scope = "subfolders" }).output:find("nested/CLAUDE.md", 1, true), "git has no say in this one")
end
