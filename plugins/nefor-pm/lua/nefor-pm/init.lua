-- Gets the plugins that a config names: downloads each with Git, builds it if it says how,
-- and lets `require` find the Lua in its lua/ folder. It starts nothing.
--
--   local folders, err = require("nefor-pm").setup {
--     { "https://github.com/amenocturne/da", ref = "v0.3.0", build = build_da },
--   }
--
--   [1]      where Git gets it from
--   ref      a branch, a tag or a commit; Git knows which
--   folder   where the plugin is in the repository, when it isn't all of it
--   build    a command, or a function that gets the package: package:path() is its folder, and
--            package:run { ... } runs a command there and returns the output, or nil and why
--            it failed. The function says in the same way that it failed.
--   dev      a folder of yours to use instead, as it is: no download and no build
--
-- `setup` returns the folder of each plugin under the key it has in the list, or nil and what
-- went wrong. A list with names works too: { da = { ... } } gives { da = "/..." }.
--
-- A plugin whose `ref` is the installed one is used as it is, and nobody is asked. With another
-- `ref`, the new version takes the place of the old one. So a branch stays where it was when it
-- was installed.
local fs = nefor.fs

-- Not on stdout, which belongs to the config.
local function say(line)
  io.stderr:write(line, "\n")
end

local function run(command, folder)
  local result, err = nefor.engine.exec(command, { cwd = folder })
  if err then return nil, "This failed: " .. table.concat(command, " ") .. "\n" .. err end
  return assert(result).stdout
end

local function clone(url, ref, folder)
  local cloned, err = run { "git", "clone", "--quiet", "--no-checkout", "--", url, folder }
  if not cloned then return nil, err end
  return run({ "git", "checkout", "--quiet", ref, "--" }, folder)
end

-- Returns the folder with the repository: plugins/amenocturne/da in the data folder.
local function get_checkout(plugin)
  if plugin.dev then return plugin.dev end
  local url, ref = plugin[1], plugin.ref
  if not ref then return nil, "It has no `ref`." end
  local name = url:gsub("%.git$", ""):match("[^/:]+/[^/]+$")
  local folder = fs.data_root() .. "/plugins/" .. name
  -- Written last, so without it the download isn't complete.
  local installed = folder .. "/.nefor-ref"
  if fs.read(installed) == ref then return folder end

  say("Downloading " .. url .. " at " .. ref)
  fs.remove_dir_all(folder)
  local done, err = clone(url, ref, folder)
  if not done then return nil, err end
  assert(fs.write_file(installed, ref))
  return folder
end

local function build(plugin, checkout)
  if type(plugin.build) ~= "function" then return run(plugin.build, checkout) end
  return plugin.build {
    path = function() return checkout end,
    run = function(_, command) return run(command, checkout) end,
  }
end

local function prepare(plugin)
  local checkout, err = get_checkout(plugin)
  if not checkout then return nil, err end
  local folder = plugin.folder and checkout .. "/" .. plugin.folder or checkout
  if not fs.is_dir(folder) then return nil, "There is no folder " .. folder end

  -- Plugins share a checkout, but one successful build says nothing about the others.
  local built = folder .. "/.nefor-built"
  if plugin.build and not plugin.dev and not fs.exists(built) then
    say("Building " .. (plugin.folder or plugin[1]))
    local _, build_err = build(plugin, checkout)
    if build_err then return nil, build_err end
    assert(fs.write_file(built, ""))
  end
  return folder
end

local function setup(plugins)
  local folders, paths, refs = {}, {}, {}
  for key, plugin in pairs(plugins) do
    local url = plugin[1]
    refs[url] = refs[url] or plugin.ref
    if refs[url] ~= plugin.ref then return nil, "There can't be two versions of " .. url end

    local folder, err = prepare(plugin)
    if err then
      return nil, "Cannot install " .. (plugin.folder or url) .. ". " .. err
    end
    folders[key] = folder
    paths[#paths + 1] = folder .. "/lua/?.lua"
    paths[#paths + 1] = folder .. "/lua/?/init.lua"
  end
  paths[#paths + 1] = package.path
  package.path = table.concat(paths, ";")
  return folders
end

return { setup = setup }
