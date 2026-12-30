-- Run as a config, with the root of this repository as its argument (executor/tests/nefor_api).
package.path = nefor.runtime.argv[1] .. "/plugins/nefor-pm/lua/?/init.lua;" .. package.path
local setup = require("nefor-pm").setup
local fs = nefor.fs
local data = fs.data_root()
local repo = NEFOR_CONFIG_DIR .. "/somebody/nefor.git"

local function sh(script)
  local result, err = nefor.engine.exec({ "sh", "-euc", script }, {
    cwd = NEFOR_CONFIG_DIR,
    env = { GIT_CONFIG_GLOBAL = "/dev/null", GIT_CONFIG_NOSYSTEM = "1" },
  })
  assert(result and not err, err)
  return (result.stdout:gsub("\n$", ""))
end

-- A new state on the branch `work/one`, in which the plugin `one` returns `value`.
local function commit(value)
  sh("cd somebody/nefor.git; echo 'return \"" .. value .. "\"' > plugins/one/lua/one/init.lua; git commit -qam " .. value)
end

local function one()
  package.loaded.one = nil
  return require("one")
end

local function fails(plugin, ...)
  local folders, err = setup { plugin }
  assert(folders == nil)
  assert(err)
  for _, part in ipairs { ... } do assert(err:find(part, 1, true), err) end
end

sh [[
  mkdir -p somebody/nefor.git && cd somebody/nefor.git
  git init -q -b main
  git config user.name Fixture
  git config user.email fixture@example.invalid
  mkdir -p plugins/one/lua/one plugins/two/lua
  echo 'return "first"' > plugins/one/lua/one/init.lua
  echo 'return 2' > plugins/two/lua/two.lua
  git add .
  git commit -qm first
  git tag -a v1 -m v1
  git checkout -qb work/one
]]
local first = sh "git -C somebody/nefor.git rev-parse HEAD"
commit "second"

-- A tag, a commit and a branch. Each takes the place of the one before.
local checkout = data .. "/plugins/somebody/nefor"
for _, version in ipairs { { "v1", "first" }, { "work/one", "second" }, { first, "first" }, { "work/one", "second" } } do
  local ref, value = table.unpack(version)
  local folders = assert(setup { one = { repo, ref = ref, folder = "plugins/one" } })
  assert(folders.one == checkout .. "/plugins/one", folders.one)
  assert(one() == value)
end

-- What is installed is used without asking, also when the branch has moved or nobody would answer.
commit "third"
assert(os.rename(repo, repo .. ".away"))
assert(setup { { repo, ref = "work/one", folder = "plugins/one" } })
assert(one() == "second")
fails({ repo, ref = "v1", folder = "plugins/one" }, "Cannot install plugins/one", "git clone", repo, "fatal:")
assert(os.rename(repo .. ".away", repo))

-- A folder of ours is used as it is.
assert(setup { { repo, dev = repo, folder = "plugins/one", build = { "false" } } })
assert(one() == "third")
assert(not fs.exists(repo .. "/plugins/one/.nefor-built"))

-- Two plugins in one checkout are built each on its own, and a failed build is tried again.
local function count(name)
  return { "sh", "-c", "echo x >> " .. name }
end
local plugins = {
  { repo, ref = "v1", folder = "plugins/one", build = count "one" },
  { repo, ref = "v1", folder = "plugins/two", build = function(package)
    assert(package:path() == checkout)
    assert(package:run { "echo", "hello" } == "hello\n")
    return package:run { "sh", "-c", "test -f tried || { touch tried; echo no compiler >&2; exit 3; }" }
  end },
}
local folders, build_err = setup(plugins)
assert(not folders)
assert(build_err)
assert(build_err:find("Cannot install plugins/two. This failed: sh -c test", 1, true), build_err)
assert(build_err:find("sh exited 3\nno compiler", 1, true), build_err)
assert(setup(plugins) and setup(plugins))
assert(fs.read(checkout .. "/one") == "x\n")
assert(require("two") == 2)

-- A new version is built too.
plugins = { { repo, ref = "work/one", folder = "plugins/one", build = count "one" } }
assert(setup(plugins))
assert(one() == "third" and fs.read(checkout .. "/one") == "x\n")

fails({ repo, ref = "nowhere" }, "Cannot install " .. repo, "git checkout", "nowhere")
fails({ repo, ref = "nowhere" }, "git checkout")
fails({ repo }, "no `ref`")
fails({ repo, ref = "v1", folder = "plugins/three" }, "no folder")
local both, versions_err = setup { { repo, ref = "v1" }, { repo, ref = first } }
assert(not both)
assert(versions_err)
assert(versions_err:find("two versions of " .. repo, 1, true), versions_err)

nefor.engine.exit(0)
