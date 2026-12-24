-- Run as a config with an empty data directory.
package.path = NEFOR_CONFIG_DIR .. "/../lua/?/init.lua;" .. package.path
local name = "nefor-pm"
local setup = require(name).setup
local data = nefor.fs.data_root()
local repo = data .. "/nefor.git"

local function run(...)
  local result = assert(nefor.engine.exec({ ... }, { cwd = data }))
  assert(result.code == 0, result.stderr)
  return result.stdout
end

local commit = run("sh", "-ec", [[
  git init -q nefor.git
  cd nefor.git
  git config user.name Fixture
  git config user.email fixture@example.invalid
  mkdir -p plugins/one/lua/one plugins/two/lua src
  echo 'return "pinned"' > plugins/one/lua/one/init.lua
  echo 'return 2' > plugins/two/lua/two.lua
  echo '[workspace]' > Cargo.toml
  echo '[package]' >> Cargo.toml
  echo 'name = "one"' >> Cargo.toml
  echo 'version = "0.1.0"' >> Cargo.toml
  echo 'fn main() {}' > src/main.rs
  git add .
  git commit -qm pinned
  git rev-parse HEAD
  echo 'return "new"' > plugins/one/lua/one/init.lua
  git commit -qam newer
]]):match("^%x+")

setup { { "missing", dev = repo, folder = "plugins/one", build = { "false" } } }
assert(require("one") == "new")
package.loaded.one = nil
assert(not pcall(setup, { { repo, commit = commit:sub(1, 8) } }))

local root = data .. "/plugins/nefor-" .. commit
run("git", "clone", repo, root)
local plugins = {
  { repo, commit = commit, folder = "plugins/one", build = { "sh", "-ec", [[
    mkdir first
    cargo build --offline --release --package one
  ]] } },
  { repo, commit = commit, folder = "plugins/two", build = { "sh", "-ec", [[
    if test ! -f partial; then touch partial; echo interrupted >&2; exit 1; fi
    mkdir second
  ]] } },
}
local ok, err = pcall(setup, plugins)
assert(not ok and err:find("interrupted", 1, true), err)
setup(plugins)
setup(plugins)
assert(nefor.fs.is_executable(root .. "/target/release/one"))
assert(nefor.fs.is_dir(root .. "/second"))
assert(require("one") == "pinned")
assert(require("two") == 2)
local newer = run("git", "-C", repo, "rev-parse", "HEAD"):match("^%x+")
setup { { repo, commit = newer, folder = "plugins/one" } }
package.loaded.one = nil
assert(require("one") == "new")
assert(nefor.fs.is_dir(data .. "/plugins/nefor-" .. newer))
print("nefor-pm passed")
nefor.engine.exit(0)
