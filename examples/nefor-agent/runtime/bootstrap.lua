-- Startup steps that run before any library can be required: check that the
-- engine was built from the nefor package's commit, install what
-- config/packages.lua declares and load it, and find the native binaries this
-- config starts. Each step returns `value, err`; init.lua turns an error into a
-- stop.
--
-- The package manager is bootstrapped the way lazy.nvim is: from a local
-- nefor checkout when one is named, otherwise cloned at the pinned commit into
-- nefor's data directory if it is missing.
return function(root)
  local host = dofile(root .. "/runtime/package-host.lua")
  local M = {}

  -- The engine and the nefor package run at the same commit: the pinned one,
  -- or a local checkout's own.
  function M.check_engine_commit(specs)
    local commit, advice
    local checkout = specs.nefor.path
    if checkout then
      local head, head_err = host.head(checkout)
      if not head then
        return { code = "package_checkout", message = ("%s is not a Git checkout of nefor (%s). "
          .. "Point NEFOR_DEV_DIR at a nefor checkout, or unset it to use the pinned package."):format(checkout, head_err) }
      end
      commit, advice = head, "Rebuild the engine from " .. checkout .. "."
    else
      commit, advice = specs.nefor.pin.value, "Install the matching engine and example agent together."
      if not commit then
        return { code = "package_pin_missing", message = "Set NEFOR_DEV_DIR to the checkout or install a stamped example." }
      end
    end
    local version = nefor.engine.version()
    local built_at = version:match("%-g(%x+)$") or version:match("^(%x+)$")
    if not built_at or (#built_at ~= 40 and #built_at ~= 64) then
      local detail = checkout and (". Rebuild the engine from the Git checkout at " .. checkout .. " to stamp its commit.")
        or ("; nefor package commit " .. commit .. ". Install a commit-stamped engine and its matching example agent together.")
      return { code = "engine_commit_missing", message = "Engine " .. version .. " has no exact build commit" .. detail }
    end
    if built_at ~= commit then
      return { code = "engine_and_package_differ",
        message = ("Engine %s; nefor package commit %s. %s"):format(version, commit, advice) }
    end
  end

  -- Install what is missing and load the packages. Every launch installs a
  -- missing package with git and its build step, and stops with their output
  -- if that fails; `nefor run --prepare-packages` does it ahead of time.
  function M.install(specs)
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
    local packages, package_err = loader(data .. "/packages", { specs.nefor, specs.da }, host)
    if package_err then return nil, package_err end
    if not packages then
      return nil, { code = "package_bootstrap", message = "Package loader returned no packages or error." }
    end
    local runtime, classifier = table.unpack(packages)
    if not runtime or not classifier then
      local missing = not runtime and "nefor" or "da"
      return nil, { code = "package_bootstrap", message = "Required example package missing: " .. missing }
    end
    return { runtime = runtime, classifier = classifier }
  end

  -- Make the nefor package's Lua libraries requirable. From here on the
  -- executor refuses synchronous subprocesses, so no actor waits on one.
  function M.load(runtime)
    nefor.engine.refuse_sync_processes()
    local exposed, err = host.expose(root, runtime)
    if not exposed then return nil, err end
    return true
  end

  -- Where nefor's native binaries are installed depends on how nefor was
  -- installed: `just install` puts them under the user's data directory, and
  -- a distribution ships them beside the engine executable.
  local function binary(layout, name)
    local dir, remedy
    if layout == "user-install" then
      local home = os.getenv("HOME")
      if not home or home:sub(1, 1) ~= "/" then
        return nil, { code = "nefor_executable_root", message = "The user install needs an absolute HOME to locate its installed plugins." }
      end
      dir, remedy = home .. "/.local/share/nefor/bin", "Reinstall the matching engine and plugins with 'just install'."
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

  -- The paths of the named binaries, keyed by name. A missing one is a
  -- startup error, found before any actor is registered or spawned.
  function M.executables(layout, names)
    local paths = {}
    for _, name in ipairs(names) do
      local path, err = binary(layout, name)
      if err then return nil, err end
      paths[name] = path
    end
    return paths
  end

  return M
end
