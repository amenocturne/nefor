-- Install what config/packages.lua names, and make nefor's Lua libraries requirable.
--
-- nefor-pm, the package manager, is one of those libraries. So it comes first, the way a
-- Neovim config gets lazy.nvim: it is cloned if its folder is missing, or taken from a
-- checkout. Then it installs the rest. Nothing is ever updated by itself; what is
-- installed changes with the pins in config/packages.lua.

local function failed(message) return nil, { code = "package_bootstrap", message = message } end

local function clone(repo, commit)
  local fs = nefor.fs
  local root = fs.data_root() .. "/nefor-pm"
  local folder = root .. "/commit-" .. commit
  if fs.is_dir(folder) then return folder end
  io.stderr:write("Installing nefor-pm at " .. commit .. "\n")
  io.stderr:flush()
  local made = fs.mkdir_p(root)
  if not made.ok then return nil, made.error end
  -- Beside its place, and moved there when it is complete: a clone that broke off must not
  -- look like an installation.
  local stage, err = fs.temp_dir(root)
  if not stage then return nil, err end
  for _, git in ipairs({
    { "git", "clone", "--no-local", "--no-checkout", "--", repo, stage },
    { "git", "-C", stage, "checkout", "--detach", commit, "--" },
  }) do
    local result
    result, err = nefor.engine.exec(git)
    if not result or result.code ~= 0 then
      fs.remove_dir_all(stage)
      return nil, result and ("exit %s\n%s%s"):format(result.code or result.signal, result.stdout, result.stderr):gsub("%s+$", "")
        or err
    end
  end
  local moved
  moved, err = os.rename(stage, folder)
  if not moved then
    fs.remove_dir_all(stage)
    return nil, err
  end
  return folder
end

local function load_manager(nefor_spec)
  local folder, err = nefor_spec.path, nil
  if not folder then
    if not nefor_spec.pin.value then
      return failed("config/packages.lua names no nefor commit. Run the example with `just run-example nefor-agent`, or install it.")
    end
    folder, err = clone(nefor_spec.repo, nefor_spec.pin.value)
    if not folder then return failed(err) end
  end
  local path = folder .. "/lua/nefor-pm/init.lua"
  local chunk
  chunk, err = loadfile(path)
  if not chunk then return failed(err) end
  local manager = chunk()
  if type(manager) ~= "function" then return failed(path .. ": expected the nefor-pm function") end
  return manager, dofile(folder .. "/lua/nefor-pm/host.lua")
end

-- `root` is the config's folder, and `checkouts` has the folders to use instead of pinned
-- packages. Returns the packages, each with its `path` and the folders in it (`roots`):
--
--   nefor        nefor itself
--   classifier   da
--   mag          the MAG language
--   programs(names)    the paths of nefor's programs, by name
--
-- With `only_install` that is all, and nothing can be required.
return function(root, checkouts, only_install)
  local wanted = dofile(root .. "/config/packages.lua")(checkouts)
  local install, host = load_manager(wanted.nefor)
  if not install then return nil, host end
  local installed, err = install(nefor.fs.data_root() .. "/packages", { wanted.nefor, wanted.da, wanted.mag }, host)
  if err then return nil, err end
  if not installed then return failed("nefor-pm returned no packages or error.") end
  local packages = { nefor = installed[1], classifier = installed[2], mag = installed[3] }
  for _, needed in ipairs({ { "nefor", "nefor" }, { "classifier", "da" }, { "mag", "mag" } }) do
    if not packages[needed[1]] then return failed("Required example package missing: " .. needed[2]) end
  end
  if only_install then return packages end

  -- Installing may wait for a program. After this nothing can, so no actor ever does.
  nefor.engine.refuse_sync_processes()
  local exposed, expose_err = host.expose(root, packages.nefor)
  if not exposed then return nil, expose_err end

  function packages.programs(names)
    local paths = {}
    for _, name in ipairs(names) do
      local path, program_err = host.program(wanted.executable_layout, name)
      if not path then return nil, program_err end
      paths[name] = path
    end
    return paths
  end
  return packages
end
