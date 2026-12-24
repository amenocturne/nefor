-- Which AGENTS.md and CLAUDE.md files an agent hears of: when it asks, and when it
-- first uses a folder.
local eq = dofile(_repo_root .. "/tests/lua/conversation-manager/harness.lua").eq
local library = require("libs.instruction-files")
local display = require("nefor.instruction_display")
local fs = nefor.fs
local quote = require("nefor.shell").quote

local ROOT = fs.data_root() .. "/project"
-- Makes these files, with the folders they are in.
local function files(...)
  for _, path in ipairs { ... } do
    path = ROOT .. "/" .. path
    assert(fs.mkdir_p(path:match("^(.*)/")).ok)
    local file <close> = assert(io.open(path, "w"))
    file:write("text")
  end
end
local function found(result)
  local out = {}
  for i, file in ipairs(result.files) do out[i] = file.relative_path end
  return out
end
local function discover(path, options)
  options = options or {}
  options.cwd = ROOT
  return assert(library.new().discover(path, options))
end

files("AGENTS.md", "README.md", "sub/CLAUDE.md", "sub/deep/x", "node_modules/pkg/AGENTS.md", "a/b/c/AGENTS.md", "a/b/c/d/AGENTS.md")

-- === Where it looks ===

do -- the folder and what is in it, four levels deep, without the folders of tools
  local result = discover(".", { scope = "subfolders" })
  eq({ result.total, found(result) }, { 3, { "AGENTS.md", "a/b/c/AGENTS.md", "sub/CLAUDE.md" } })
  eq(found(discover("sub", { scope = "subfolders" })), { "CLAUDE.md" })
  eq(discover("node_modules", { scope = "subfolders" }).total, 0)
end

do -- outside Git: from the nearest folder above that has one
  for path, root in pairs { ["sub/CLAUDE.md"] = "/sub", ["sub/deep"] = "/sub", ["sub/not there yet"] = "/sub", ["a/b"] = "" } do
    local result = discover(path)
    eq({ result.root, result.resolved_scope }, { ROOT .. root, "nearest_ancestor" }, path)
  end
end

do -- in Git: the whole repository, however deep
  files("repo/AGENTS.md", "repo/1/2/3/4/5/6/CLAUDE.md")
  assert(os.execute("git init --quiet " .. quote(ROOT .. "/repo")))
  local result = discover("repo/1/2")
  eq({ result.resolved_scope, found(result) }, { "git_repo", { "1/2/3/4/5/6/CLAUDE.md", "AGENTS.md" } })
end

do -- links aren't followed, and a folder that can't be read doesn't hide the others
  files("odd/closed/AGENTS.md", "odd/open/AGENTS.md")
  assert(os.execute("ln -s ../sub " .. quote(ROOT .. "/odd/linked")))
  assert(os.execute("ln -s open/AGENTS.md " .. quote(ROOT .. "/odd/CLAUDE.md")))
  assert(os.execute("chmod 000 " .. quote(ROOT .. "/odd/closed")))
  local result = discover("odd", { scope = "subfolders" })
  assert(os.execute("chmod 700 " .. quote(ROOT .. "/odd/closed")))
  eq(found(result), { "open/AGENTS.md" })
end

do -- the first fifty, and how to see the rest
  for i = 1, 55 do files(("many/%02d/AGENTS.md"):format(i)) end
  local result = discover("many", { scope = "subfolders" })
  eq({ #result.files, result.files[50].relative_path }, { 50, "50/AGENTS.md" })
  local text = display.format_discovery(result)
  assert(text:find("status: truncated results, shown first 50 out of 55", 1, true) and text:find("on a narrower path", 1, true))
end

-- === What the agent reads ===

do
  local instructions = library.new()
  local function text(options)
    options.cwd, options.scope, options.principal = ROOT, "subfolders", "lead"
    return display.format_discovery(instructions.discover("sub", options))
  end
  local head = "Instruction files for " .. ROOT .. "/sub\nstatus: all files shown\n\n"
  eq(text {}, head .. "unread\n- CLAUDE.md")
  instructions.mark_read_for_tool_call("lead", "read_file", { path = "CLAUDE.md", cwd = "sub" }, ROOT)
  eq(text {}, head .. "read\n- CLAUDE.md")
  eq(text { unread_only = true }, "No instruction files found for " .. ROOT .. "/sub.")
end

-- === Reminders ===

-- An agent, and the reminders that it got. `fails` is why it gets none now.
local function agent(name)
  local self = { got = {} }
  function self.valid() return name ~= nil end
  function self.principal_key() return name end
  function self.notice(text, options)
    if self.fails then return nil, { message = self.fails } end
    self.got[#self.got + 1] = options.path
    self.text = text
    return true
  end
  return self
end

do -- each agent hears once of a folder, the first time that it uses it
  local instructions = library.new()
  instructions.record_tool_contexts_from_advertise { tools = { { name = "read_file", context = { folders = { { from = "file_path", arg = "path" } } } },
    { name = "calculate" } } }
  local function uses(who, path) return instructions.emit_reminders_for_tool_call("read_file", { path = path }, who, ROOT) end
  local lead, worker = agent("lead"), agent("worker")
  lead.fails = "refused"
  eq(select(2, uses(lead, "sub/x")).message, "refused")
  lead.fails = nil
  eq({ uses(lead, "sub/x"), uses(lead, "sub/y"), uses(lead, "a/x"), uses(worker, "sub/x") }, { 1, 0, 1, 1 })
  eq({ lead.got, worker.got }, { { ROOT .. "/sub", ROOT }, { ROOT .. "/sub" } })
  eq(lead.text:match("^[^\n]*"), "Local instruction files available for " .. ROOT)
  assert(lead.text:find("- AGENTS.md", 1, true) and lead.text:find("Contents are not loaded automatically", 1, true))
  eq({ uses(agent(nil), "sub/x"), (instructions.emit_reminders_for_tool_call("calculate", {}, lead, ROOT)) }, { 0, 0 })
  eq(uses(lead, "/bin/x"), 0, "nothing to say of a folder without any")

  local popen = io.popen
  io.popen = function() return nil, "cannot start Git" end
  local count, err = uses(agent("another"), "sub/x")
  io.popen = popen
  eq({ count, err.message }, { 0, "cannot start Git" })
end

do -- which folders a call uses is up to the tool
  local instructions = library.new()
  for from, case in pairs { directory = { "sub", "/sub" }, file_path = { "sub/deep", "/sub" }, path_or_file = { "sub/deep", "/sub/deep" }, cwd = { "a/./b/", "/a/b" } } do
    instructions.record_tool_contexts_from_advertise { tools = { { name = from, context = { folders = { { from = from, arg = "path" }, { from = from, arg = "path" } } } } } }
    eq(instructions.folders_for_tool_call(from, { path = case[1] }, ROOT), { ROOT .. case[2] }, from)
  end
end
