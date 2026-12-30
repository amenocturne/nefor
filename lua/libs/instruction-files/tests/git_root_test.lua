-- Which repository a folder is in, asked of the real git.
local eq = require("tests.lua.eq")
local git_root = require("libs.instruction-files.git-root")
local quote = require("nefor.shell").quote

local ROOT = nefor.fs.data_root() .. "/repositories"
assert(nefor.fs.mkdir_p(ROOT .. "/plain"))
local function shell(script)
  local pipe = assert(io.popen("exec 2>&1; cd " .. quote(ROOT) .. " && " .. script))
  local printed = pipe:read("a")
  assert(pipe:close(), printed)
  return printed
end
shell [[
  export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
  git init -q repo && cd repo && mkdir -p 'nested dir'
  git -c user.name=T -c user.email=t@example.invalid commit -q --allow-empty -m first
  git worktree add -q --detach '../linked worktree ' && mkdir -p '../linked worktree /nested'
]]
-- Git answers with the folder that a link leads to.
local REAL = shell("pwd -P"):gsub("\n$", "")

-- `nefor.spawn` without an engine: the program runs to its end at once. `setup` is shell.
local setup = "export GIT_CEILING_DIRECTORIES=" .. quote(REAL)
local function run_git(options)
  local errors = ROOT .. "/errors"
  local words = {}
  for i, word in ipairs(options.command) do words[i] = quote(word) end
  local pipe = assert(io.popen(setup .. "; exec " .. table.concat(words, " ") .. " 2>" .. quote(errors)))
  for line in pipe:lines() do options.on_stdout(line) end
  local _, _, code = pipe:close()
  for line in io.lines(errors) do options.on_stderr(line) end
  options.on_exit(code)
  return {}
end
nefor.spawn = run_git
local function asked(folder)
  local answer
  git_root(folder, function(root, err) answer = { root = root, err = err } end)
  return assert(answer, "no answer")
end

do -- the repository, also of a linked worktree, whatever its name looks like
  eq(asked(ROOT .. "/repo/nested dir"), { root = REAL .. "/repo" })
  eq(asked(ROOT .. "/linked worktree /nested"), { root = REAL .. "/linked worktree " })
end

do -- a folder in no repository, in every language that the user may speak
  eq(asked(ROOT .. "/plain"), {})
  local english = setup
  setup = english .. "; export LANG=de_DE.UTF-8 LC_ALL=de_DE.UTF-8 LANGUAGE=de"
  eq(asked(ROOT .. "/plain"), {})
  setup = english
end

do -- anything else that git says isn't an answer
  local refused = asked(ROOT .. "/not there")
  eq({ refused.root, refused.err.kind }, { nil, "git_query" })
  assert(refused.err.message:find("cannot change to", 1, true), refused.err.message)
end

do -- git isn't installed
  local installed = setup
  shell('mkdir programs && ln -s "$(command -v env)" programs')
  setup = "PATH=" .. quote(ROOT .. "/programs")
  local missing = asked(ROOT .. "/plain").err
  setup = installed
  eq(missing.kind, "git_query")
  assert(missing.message:find("git", 1, true), missing.message)
end

do -- what git prints when it stops at another disk, and what only looks like that
  local MOUNT = "fatal: not a git repository (or any parent up to mount point /Volumes/x)"
  local STOPPED = "Stopping at filesystem boundary (GIT_DISCOVERY_ACROSS_FILESYSTEM not set)."
  local lines
  local function stopped_at_mount(options)
    for _, line in ipairs(lines) do options.on_stderr(line) end
    options.on_exit(128)
    return {}
  end
  nefor.spawn = stopped_at_mount
  lines = { MOUNT, STOPPED }
  eq(asked("/Volumes/x/folder"), {})
  for _, other in ipairs { { MOUNT }, { MOUNT, "more", STOPPED },
    { "fatal: not a git repository (or any of the parent directories): .git", "more" },
    { "fatal: detected dubious ownership in repository at '/x'" } } do
    lines = other
    eq(asked("/x").err, { kind = "git_query", message = table.concat(other, "\n") })
  end

  local function unavailable() return nil, "too many programs" end
  nefor.spawn = unavailable
  eq(asked("/x").err, { kind = "git_query", message = "too many programs" })
end
