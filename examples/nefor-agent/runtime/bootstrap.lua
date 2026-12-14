-- Startup that runs before any library can be required, as one call:
--   1. install what config/packages.lua declares and is missing;
--   2. stop there for `--prepare-packages`; otherwise make the nefor
--      package's Lua libraries requirable;
--   3. hand back the packages and a way to find nefor's native binaries.
-- It returns `packages, err`; init.lua decides what an error means.
--
-- The package manager is bootstrapped the way lazy.nvim is: from a local
-- nefor checkout when one is named, otherwise cloned at the pinned commit into
-- nefor's data directory if it is missing.
local host

-- Install what is missing and load the packages. Every launch installs a
-- missing package with git and its build step, and stops with their output
-- if that fails; `nefor run --prepare-packages` does it ahead of time.
local function install(specs)
  local data = nefor.fs.data_root()
  local loader
  local checkout = specs.nefor.path
  if checkout then
    local path = checkout .. "/package-loader/load.lua"
    local chunk, err = loadfile(path)
    if not chunk then return nil, { code = "package_bootstrap", message = err } end
    loader = chunk()
    if type(loader) ~= "function" then
      return nil, { code = "package_bootstrap", message = path .. ": expected the loader function" }
    end
  else
    local err
    loader, err = host.bootstrap(data .. "/package-loader", specs.nefor.repo, specs.nefor.pin.value)
    if not loader then return nil, { code = "package_bootstrap", message = err } end
  end
  local packages, package_err = loader(data .. "/packages", { specs.nefor, specs.da, specs.mag }, host)
  if package_err then return nil, package_err end
  if not packages then
    return nil, { code = "package_bootstrap", message = "Package loader returned no packages or error." }
  end
  local runtime, classifier, mag = table.unpack(packages)
  if not runtime or not classifier or not mag then
    local missing = not runtime and "nefor" or not classifier and "da" or "mag"
    return nil, { code = "package_bootstrap", message = "Required example package missing: " .. missing }
  end
  return { runtime = runtime, classifier = classifier, mag = mag }
end


-- Where nefor's native binaries are installed depends on how nefor was
-- installed: `just install all` puts them under the user's data directory, and
-- a distribution ships them beside the engine executable.
local function binary(layout, name)
  local dir, remedy
  if layout == "user-install" then
    local home = os.getenv("HOME")
    if not home or home:sub(1, 1) ~= "/" then
      return nil, { code = "nefor_executable_root", message = "The user install needs an absolute HOME to locate its installed plugins." }
    end
    dir, remedy = home .. "/.local/share/nefor/bin", "Reinstall the matching engine and plugins with 'just install all'."
  elseif layout == "distribution" then
    local engine, err = nefor.engine.executable()
    dir = engine and engine:match("^(.*)/[^/]+$")
    if not dir then
      return nil, { code = "nefor_executable_root", message = "Cannot locate shipped plugins from the running engine: " .. (err or engine or "path unavailable") .. "." }
    end
    remedy = "Reinstall the matching engine and its shipped plugins together."
  else
    return nil, { code = "nefor_executable_root", message = "Unknown Nefor executable layout: " .. tostring(layout) }
  end
  local path = dir .. "/" .. name
  if not nefor.fs.is_executable(path) then
    return nil, { code = "nefor_executable_missing", message = "Missing or non-executable Nefor binary " .. path .. ". " .. remedy }
  end
  return path
end

-- root: the example's folder. checkouts: local directories to use instead
-- of pinned packages. prepare_only: install and stop.
-- packages: { prepared = true } after `prepare_only`, otherwise { runtime,
-- classifier, mag, executables(names) }; `executables` returns the paths of the
-- named binaries, keyed by name, or the error for the first one missing.
return function(root, checkouts, prepare_only)
  host = dofile(root .. "/runtime/package-host.lua")
  local specs = dofile(root .. "/config/packages.lua")(checkouts)
  local packages, err = install(specs)
  if err then return nil, err end
  if prepare_only then return { prepared = true } end
  -- From here on the executor refuses synchronous subprocesses, so no actor
  -- waits on one.
  nefor.engine.refuse_sync_processes()
  local exposed, expose_err = host.expose(root, packages.runtime)
  if not exposed then return nil, expose_err end
  function packages.executables(names)
    local paths = {}
    for _, name in ipairs(names) do
      local path, binary_err = binary(specs.executable_layout, name)
      if binary_err then return nil, binary_err end
      paths[name] = path
    end
    return paths
  end
  return packages
end
