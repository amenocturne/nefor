-- What nefor-pm needs from the engine a config runs in (README.md), and two things only
-- the nefor package needs: making its Lua libraries requirable and finding its programs.
--
-- A config loads this file from the same checkout as nefor-pm, before anything can be
-- required.
local fs, engine = nefor.fs, nefor.engine
local M = { fs = {} }

function M.run(argv, cwd)
  local result, err = engine.exec(argv, { cwd = cwd })
  -- A program that failed is a result too; without one, it could not be started.
  return result or { stdout = "", stderr = err }
end

function M.progress(line)
  io.stderr:write(line, "\n")
  io.stderr:flush()
end

local function outcome(result)
  if result.ok then return true end
  return nil, result.error
end

function M.fs.kind(path)
  if fs.is_dir(path) then return "directory" end
  if fs.exists(path) or fs.is_symlink(path) then return "other" end
  return "missing"
end

-- In the same folder, so that the finished install can be moved into place.
function M.fs.stage(parent)
  local ok, err = outcome(fs.mkdir_p(parent))
  if not ok then return nil, err end
  return fs.temp_dir(parent)
end

M.fs.rename = os.rename
function M.fs.remove_tree(path) return outcome(fs.remove_dir_all(path)) end

-- Let `require` find the modules of a config and of the nefor package it installed. The
-- config's own come first.
function M.expose(config, package_of_nefor)
  local lua = package_of_nefor.roots.lua
  local roots = { config, lua, lua .. "/libs" }
  -- Plugins keep their Lua beside their source.
  local plugins = package_of_nefor.path .. "/plugins"
  local entries, err = fs.list_dir(plugins)
  if not entries then return nil, { code = "filesystem", message = err } end
  table.sort(entries, function(a, b) return a.name < b.name end)
  for _, entry in ipairs(entries) do
    local folder = plugins .. "/" .. entry.name .. "/lua"
    if entry.is_dir and fs.is_dir(folder) then roots[#roots + 1] = folder end
  end
  local paths = {}
  for _, root in ipairs(roots) do
    paths[#paths + 1] = root .. "/?.lua"
    paths[#paths + 1] = root .. "/?/init.lua"
  end
  package.path = table.concat(paths, ";") .. ";" .. package.path
  return true
end

local function problem(code, message) return nil, { code = code, message = message } end

-- The path of one of nefor's programs. Every way to install nefor puts them beside the engine.
function M.program(name)
  local running, err = engine.executable()
  local folder = running and running:match("^(.*)/[^/]+$")
  if not folder then
    return problem("nefor_executable_root", "Cannot find the folder of the running engine: " .. (err or running))
  end
  local path = folder .. "/" .. name
  if fs.is_executable(path) then return path end
  return problem("nefor_executable_missing",
    "Missing or non-executable Nefor binary " .. path .. ". Reinstall the matching engine and its shipped plugins together.")
end

return M
