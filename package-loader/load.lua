local function failure(spec, kind, operation, detail)
  return { package = spec.name, kind = kind, operation = operation, detail = detail }
end

local function run(host, spec, kind, operation, argv, cwd)
  local result, err = host.run(argv, cwd)
  if not result or result.code ~= 0 then
    return nil, failure(spec, kind, operation, result or err)
  end
  return result
end

local function install(host, spec, stage)
  local ok, err = run(host, spec, "git", "clone", {
    "git", "clone", "--no-local", "--no-checkout", "--", spec.repo, stage,
  })
  if not ok then return nil, err end

  local pin = spec.pin
  local object = pin.value
  if pin.kind == "tag" then
    ok, err = run(host, spec, "git", "find tag", {
      "git", "show-ref", "--verify", "--hash", "--", "refs/tags/" .. object,
    }, stage)
    if not ok then return nil, err end
    object = ok.stdout:gsub("\n$", "")
  end
  ok, err = run(host, spec, "git", "resolve commit", {
    "git", "rev-parse", "--verify", "--end-of-options", object .. "^{commit}",
  }, stage)
  if not ok then return nil, err end
  local commit = ok.stdout:gsub("\n$", "")
  if pin.kind == "commit" and commit ~= pin.value:lower() then
    return nil, failure(spec, "git", "resolve commit", "pin does not identify a commit directly")
  end
  ok, err = run(host, spec, "git", "checkout", { "git", "checkout", "--detach", commit, "--" }, stage)
  if not ok then return nil, err end

  if spec.build then
    host.progress("Building " .. spec.name)
    if type(spec.build) == "function" then
      ok, err = spec.build(stage, host.run)
      if not ok then return nil, failure(spec, "build", "callback", err) end
    else
      ok, err = run(host, spec, "build", "command", spec.build, stage)
      if not ok then return nil, err end
    end
  end
  return true
end

local function cache_path(root, spec)
  local pin = spec.pin
  if pin.kind == "commit" and (#pin.value == 40 or #pin.value == 64) and pin.value:match("^%x+$") then
    return root .. "/" .. spec.name .. "/commit-" .. pin.value:lower()
  end
  if pin.kind == "tag" and pin.value ~= "" then
    -- Keep slashes out of the filename and preserve case on case-insensitive filesystems.
    local key = pin.value:gsub("[^a-z0-9_-]", function(c) return ("%%%02x"):format(c:byte()) end)
    return root .. "/" .. spec.name .. "/tag-" .. key
  end
  return nil, failure(spec, "spec", "select pin", "expected a full commit ID or an exact tag name")
end

local function select_checkout(root, host, spec)
  if spec.dev then
    local kind, err = host.fs.kind(spec.dev)
    if not kind then return nil, failure(spec, "filesystem", "inspect dev checkout", err) end
    if kind ~= "directory" then
      return nil, failure(spec, "dev", "select checkout", "not a directory: " .. spec.dev)
    end
    host.progress("Using dev checkout for " .. spec.name)
    return spec.dev
  end

  local path, err = cache_path(root, spec)
  if not path then return nil, err end
  local kind
  kind, err = host.fs.kind(path)
  if not kind then return nil, failure(spec, "filesystem", "inspect install", err) end
  if kind == "directory" then
    host.progress("Using installed " .. spec.name)
    return path
  end
  if kind ~= "missing" then
    return nil, failure(spec, "filesystem", "inspect install", "not a directory: " .. path)
  end

  host.progress("Installing " .. spec.name)
  local stage
  stage, err = host.fs.stage(root .. "/" .. spec.name)
  if not stage then return nil, failure(spec, "filesystem", "create staging directory", err) end
  -- A checkout becomes a cache hit only after its build succeeds.
  local ok
  ok, err = install(host, spec, stage)
  if ok then
    ok, err = host.fs.rename(stage, path)
    if ok then return path end
    err = failure(spec, "filesystem", "place install", err)
  end
  local removed, cleanup_err = host.fs.remove_tree(stage)
  if not removed then err.cleanup = cleanup_err end
  return nil, err
end

return function(root, specs, host)
  local packages = {}
  for _, spec in ipairs(specs) do
    if not spec.name:match("^[a-z0-9][a-z0-9_.-]*$") then
      return nil, failure(spec, "spec", "select package", "expected a lowercase package name")
    end
    local path, err = select_checkout(root, host, spec)
    if not path then return nil, err end
    local roots = {}
    for _, layout in ipairs({ "lua", "bin", "mag" }) do
      local dir = path .. "/" .. layout
      local kind, inspect_err = host.fs.kind(dir)
      if not kind then return nil, failure(spec, "filesystem", "inspect " .. layout, inspect_err) end
      if kind == "directory" then roots[layout] = dir end
    end
    packages[#packages + 1] = { name = spec.name, path = path, roots = roots }
  end
  return packages
end
