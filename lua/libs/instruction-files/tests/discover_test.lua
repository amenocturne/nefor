-- Which AGENTS.md and CLAUDE.md files an agent hears of: when it asks, and when it
-- first uses a folder.
local eq = dofile(_repo_root .. "/tests/lua/eq.lua")
local display = require("nefor.instruction_display")
local fs = nefor.fs
local quote = require("nefor.shell").quote

local ROOT = fs.data_root() .. "/project"
-- Makes these files, with the folders they are in.
local function files(...)
  for _, path in ipairs { ... } do
    path = ROOT .. "/" .. path
    assert(fs.mkdir_p(path:match("^(.*)/")))
    local file <close> = assert(io.open(path, "w"))
    file:write("text")
  end
end
local function found(result)
  local out = {}
  for i, file in ipairs(result.files) do out[i] = file.path end
  return out
end

-- Git, which knows one repository.
local git = { root = nil, fails = nil, asked = {} }
package.loaded["libs.instruction-files.git-root"] = function(folder, done)
  git.asked[#git.asked + 1] = folder
  if git.fails then return done(nil, { kind = "git_query", message = git.fails }) end
  done(git.root)
end
local library = require("libs.instruction-files")
local function new() return library.new { most_files = 50, levels = 4 } end

-- What is found for a path. `instructions` can remember what was read.
local function discover(path, options, instructions)
  options = options or {}
  options.cwd = ROOT
  local result
  ;(instructions or new()).discover(path, options, function(answer, err) result = assert(answer, err) end)
  return result
end

files("AGENTS.md", "README.md", "sub/CLAUDE.md", "sub/deep/x", "node_modules/pkg/AGENTS.md", "a/b/c/AGENTS.md", "a/b/c/d/AGENTS.md")

-- === Where it looks ===

do -- the folder and what is in it, four levels deep, without the folders of tools
  local result = discover(".", { only_below = true })
  eq({ result.total, found(result) }, { 3, { "AGENTS.md", "a/b/c/AGENTS.md", "sub/CLAUDE.md" } })
  eq(found(discover("sub", { only_below = true })), { "CLAUDE.md" })
  eq(discover("node_modules", { only_below = true }).total, 0)
end

do -- outside Git: from the nearest folder above that has one
  for path, root in pairs { ["sub/CLAUDE.md"] = "/sub", ["sub/deep"] = "/sub", ["sub/not there yet"] = "/sub", ["a/b"] = "" } do
    local result = discover(path)
    eq({ result.root, result.scope }, { ROOT .. root, "nearest_ancestor" }, path)
  end
end

do -- outside Git: what lies on the way up and below the folder, and nothing of what lies beside it
  files("home/CLAUDE.md", "home/other/AGENTS.md", "home/work/AGENTS.md", "home/work/1/2/3/4/5/6/x", "home/work/1/2/3/4/5/6/7/CLAUDE.md")
  files("home/plain/1/2/3/4/5/6/x")
  local result = discover("home/plain/1/2/3/4/5/6")
  eq({ result.root, found(result) }, { ROOT .. "/home", { ROOT .. "/AGENTS.md", "CLAUDE.md" } })
  result = discover("home/work/1/2/3/4/5/6")
  eq({ result.root, found(result) }, { ROOT .. "/home/work",
    { ROOT .. "/AGENTS.md", ROOT .. "/home/CLAUDE.md", "AGENTS.md", "1/2/3/4/5/6/7/CLAUDE.md" } })
end

do -- in Git: the whole repository, however deep
  files("repo/AGENTS.md", "repo/1/2/3/4/5/6/CLAUDE.md")
  git.root = ROOT .. "/repo"
  local result = discover("repo/1/not there yet")
  git.root = nil
  eq(git.asked[#git.asked], ROOT .. "/repo/1")
  eq({ result.scope, found(result) }, { "git_repo", { "1/2/3/4/5/6/CLAUDE.md", "AGENTS.md" } })
end

do -- links aren't followed, and a folder that can't be read doesn't hide the others
  files("odd/closed/AGENTS.md", "odd/open/AGENTS.md")
  assert(os.execute("ln -s ../sub " .. quote(ROOT .. "/odd/linked")))
  assert(os.execute("ln -s open/AGENTS.md " .. quote(ROOT .. "/odd/CLAUDE.md")))
  assert(os.execute("chmod 000 " .. quote(ROOT .. "/odd/closed")))
  local result = discover("odd", { only_below = true })
  assert(os.execute("chmod 700 " .. quote(ROOT .. "/odd/closed")))
  eq(found(result), { "open/AGENTS.md" })
end

do -- the first fifty, and how to see the rest
  for i = 1, 55 do files(("many/%02d/AGENTS.md"):format(i)) end
  local result = discover("many", { only_below = true })
  eq({ #result.files, result.files[50].path }, { 50, "50/AGENTS.md" })
  local text = display.format_discovery(result)
  assert(text:find("status: truncated results, shown first 50 out of 55", 1, true) and text:find("on a narrower path", 1, true))
end

-- === What the agent reads ===

eq(display.format_discovery(discover("sub", { only_below = true })),
  "Instruction files for " .. ROOT .. "/sub\nstatus: all files shown\n\n- CLAUDE.md")

-- === Reminders ===

local function learn_read_file(instructions)
  instructions.learn_tools { { name = "read_file", context = { folders = { { from = "file_path", arg = "path" } } } }, { name = "calculate" } }
end

do -- each agent hears once of a folder, the first time that it uses it, and what it knows can be saved
  local saved = {}
  local instructions = library.new { most_files = 50, levels = 4, on_learned = function(...) saved[#saved + 1] = table.pack(...) end }
  learn_read_file(instructions)
  local text
  local function uses(who, path, tool)
    local folders = {}
    instructions.remind(who, { tool = tool or "read_file", args = { path = path } }, ROOT, function(notice, root)
      text = notice
      folders[#folders + 1] = root
    end, function(err) folders.failed = err and err.message end)
    return folders
  end
  git.fails = "cannot start Git"
  eq(uses("lead", "sub/x"), { failed = "cannot start Git" })
  git.fails = nil
  eq({ uses("lead", "sub/x"), uses("lead", "sub/y"), uses("lead", "a/x"), uses("worker", "sub/x") },
    { { ROOT .. "/sub" }, {}, { ROOT }, { ROOT .. "/sub" } })
  eq(text, "Local instruction files available for " .. ROOT .. "/sub\nstatus: all files shown\n\nunread\n- " .. ROOT .. "/AGENTS.md\n- CLAUDE.md\n\n"
    .. "Contents are not loaded automatically. Read any that seem relevant.")
  uses("reader", "sub/CLAUDE.md")
  assert(text:find("\n\nread\n- CLAUDE.md\n", 1, true), text)
  eq({ uses("lead", nil), uses("lead", 7), uses("lead", "sub/x", "calculate"), uses("lead", "sub/x", "unknown") }, { {}, {}, {}, {} })

  eq(uses("lead", "/bin/later"), {}, "nothing to say of a folder without any")
  files("later/x")
  git.root = ROOT .. "/later"
  eq(uses("lead", "later/x"), {})
  files("later/AGENTS.md")
  eq(uses("lead", "later/x"), { ROOT .. "/later" }, "it has some now")
  git.root = nil
  uses("lead", "sub/CLAUDE.md")
  uses("lead", "sub/CLAUDE.md")

  local reopened = new()
  learn_read_file(reopened)
  for i, row in ipairs(saved) do
    if row[1] == "lead" then reopened.restore_memory(table.unpack(row, 1, 4)) end
    saved[i] = table.concat(row, " ", 1, 3):gsub((ROOT:gsub("%p", "%%%0")), "")
  end
  eq(saved, { "lead reminder /sub", "lead reminder ", "worker reminder /sub", "reader read /sub/CLAUDE.md", "reader reminder /sub", "lead reminder /later", "lead read /sub/CLAUDE.md" })
  reopened.remind("lead", { tool = "read_file", args = { path = "sub/x" } }, ROOT, error, function() end)
  eq(discover("sub", { principal = "lead" }, reopened).files,
    { { path = ROOT .. "/AGENTS.md", read = false }, { path = "CLAUDE.md", read = true } })
end

do -- which folders a call uses is up to the tool
  local instructions = new()
  for from, case in pairs { directory = { "sub", "/sub" }, file_path = { "sub/deep", "/sub" }, path_or_file = { "sub/deep", "/sub/deep" }, cwd = { "a/./b/", "/a/b" } } do
    instructions.learn_tools { { name = from, context = { folders = { { from = from, arg = "path" }, { from = from, arg = "path" } } } } }
    eq(instructions.folders_of_call(from, { path = case[1] }, ROOT), { ROOT .. case[2] }, from)
  end
  instructions.learn_tools { { name = "edit", context = { folders = { { from = "file_path" }, { from = "directory", arg = "out", default = "build" } } } } }
  eq(instructions.folders_of_call("edit", { path = "x/y", cwd = "a" }, ROOT), { ROOT .. "/a/x", ROOT .. "/a/build" })
end
