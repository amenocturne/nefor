-- Adapter from the example agent's engine bindings to the Git loader's host contract.
local fs = nefor.fs
local M = {}

function M.run(argv, cwd)
  local ran, result, err = pcall(nefor.engine.exec, argv, { cwd = cwd })
  if not ran then
    -- The standalone executor runs subprocesses only while preparing packages.
    return { stdout = "", stderr = tostring(result)
      .. "\nA package is missing. Install it with 'nefor run --prepare-packages'." }
  end
  -- Startup and the Git loader inspect the host result, even on failure.
  return result or { stdout = "", stderr = err }
end

function M.detail(result)
  if type(result) ~= "table" then return tostring(result) end
  local status = result.code and ("exit " .. result.code .. "\n")
    or (result.signal and ("signal " .. result.signal .. "\n") or "")
  return (status .. result.stdout .. result.stderr):gsub("%s+$", "")
end

function M.progress(line)
  io.stderr:write(line, "\n")
  io.stderr:flush()
end

local function read(path)
  local file = io.open(path, "rb")
  if not file then return nil end
  local text = file:read("a")
  file:close()
  return text
end

-- The checkout's HEAD commit, read from Git's files: the executor refuses
-- synchronous subprocesses, and this runs before any peer exists.
function M.head(dir)
  local gitdir = dir .. "/.git"
  if not fs.is_dir(gitdir) then
    local target = (read(gitdir) or ""):match("^gitdir: (.-)%s*$")
    if not target then return nil, gitdir .. ": not a Git directory or link" end
    gitdir = target:sub(1, 1) == "/" and target or (dir .. "/" .. target)
  end
  local common = gitdir
  local commondir = read(gitdir .. "/commondir")
  if commondir then
    commondir = commondir:gsub("%s+$", "")
    common = commondir:sub(1, 1) == "/" and commondir or (gitdir .. "/" .. commondir)
  end
  local head = read(gitdir .. "/HEAD")
  if not head then return nil, gitdir .. "/HEAD: unreadable" end
  head = head:gsub("%s+$", "")
  local ref = head:match("^ref: (.+)$")
  if not ref then return head end
  local value = read(gitdir .. "/" .. ref) or read(common .. "/" .. ref)
  if value then return (value:gsub("%s+$", "")) end
  for line in (read(common .. "/packed-refs") or ""):gmatch("[^\n]+") do
    local hash, name = line:match("^(%x+) (.+)$")
    if name == ref then return hash end
  end
  return nil, "unresolved Git ref " .. ref
end

local function outcome(result)
  if result.ok then return true end
  return nil, result.error
end

M.fs = {
  kind = function(path)
    if fs.is_dir(path) then return "directory" end
    if fs.exists(path) or fs.is_symlink(path) then return "other" end
    return "missing"
  end,
  stage = function(parent)
    local ok, err = outcome(fs.mkdir_p(parent))
    if not ok then return nil, err end
    -- Keep staging on the destination filesystem for the final rename.
    return fs.temp_dir(parent)
  end,
  rename = os.rename,
  remove_tree = function(path) return outcome(fs.remove_dir_all(path)) end,
}

function M.bootstrap(root, repo, pin)
  local path = root .. "/commit-" .. pin
  local kind = M.fs.kind(path)
  if kind == "missing" then
    M.progress("Installing package loader at " .. pin)
    local stage, err = M.fs.stage(root)
    if not stage then return nil, err end
    local result = M.run { "git", "clone", "--no-local", "--no-checkout", "--", repo, stage }
    if result.code == 0 then
      result = M.run({ "git", "checkout", "--detach", pin, "--" }, stage)
    end
    if result.code ~= 0 then
      M.fs.remove_tree(stage)
      return nil, M.detail(result)
    end
    local ok
    ok, err = os.rename(stage, path)
    if not ok then
      M.fs.remove_tree(stage)
      return nil, err
    end
  elseif kind ~= "directory" then
    return nil, "not a directory: " .. path
  end
  local loader, err = loadfile(path .. "/package-loader/load.lua")
  if not loader then return nil, err end
  return loader()
end

function M.expose(config, selected)
  local lua_root = selected.roots.lua
  if not lua_root then
    return nil, { code = "filesystem", message = "Missing Nefor Lua root: " .. selected.path .. "/lua" }
  end
  local roots = { config, lua_root, lua_root .. "/libs" }
  -- The upstream checkout keeps plugin Lua beside the plugin sources.
  local plugins = selected.path .. "/plugins"
  local entries, err = fs.list_dir(plugins)
  if not entries then return nil, { code = "filesystem", message = err } end
  table.sort(entries, function(a, b) return a.name < b.name end)
  for _, entry in ipairs(entries) do
    local dir = plugins .. "/" .. entry.name .. "/lua"
    if entry.is_dir and fs.is_dir(dir) then roots[#roots + 1] = dir end
  end
  local paths = {}
  for _, root in ipairs(roots) do
    paths[#paths + 1] = root .. "/?.lua"
    paths[#paths + 1] = root .. "/?/init.lua"
  end
  package.path = table.concat(paths, ";") .. ";" .. package.path
  return true
end

return M
