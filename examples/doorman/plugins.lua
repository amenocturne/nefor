-- A plugin is a folder with Lua in it. If it needs a program, it starts one, the way we
-- started the door. So getting a plugin means having its folder where `require` looks.
--
-- You can do that by hand: git clone, build, add it to package.path. nefor-pm does it for
-- you. It is a plugin too, the first one, so we get it by hand:

local github = "https://github.com/amenocturne/nefor.git"
-- The commit this nefor was built from, so that its plugins always fit.
-- A release and a development build both end in -g<commit>. Without tags a release is just the commit.
local version = nefor.engine.version()
local commit = version:match("%-g(%x+)$") or version:match("^%x+$")

local function git(...)
  local result = assert(nefor.engine.exec { "git", ... })
  assert(result.code == 0, result.stderr)
end

local function download()
  assert(commit and (#commit == 40 or #commit == 64),
    "This build has no full Git commit. Set NEFOR_DEV_DIR to a nefor checkout.")
  local folder = nefor.fs.data_root() .. "/plugins/amenocturne/nefor"
  local installed = folder .. "/.nefor-ref" -- nefor-pm looks there too
  if nefor.fs.read(installed) == commit then return folder end

  print("Downloading " .. github)
  nefor.fs.remove_dir_all(folder)
  git("clone", github, folder)
  git("-C", folder, "checkout", "--quiet", commit)
  assert(nefor.fs.write_file(installed, commit))
  return folder
end

-- `just run-example` names the checkout you are in. Then nothing is downloaded, and what
-- you change there is what runs.
local checkout = os.getenv("NEFOR_DEV_DIR")
local nefor_folder = checkout or download()

package.path = nefor_folder .. "/plugins/nefor-pm/lua/?/init.lua;" .. package.path

-- OpenAI lives in the same checkout. nefor-pm puts its Lua where `require` looks.
assert(require("nefor-pm").setup {
  { github, ref = commit, folder = "plugins/openai", dev = checkout },
})

-- Nothing in nefor knows about nefor-pm. Don't like it? Write your own.
