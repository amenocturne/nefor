-- This lock records prepared bytes in the trusted local installation. It is not
-- a signature or a defense against concurrent edits to the installation.
local fs = nefor.fs
local M = {}

function M.select(data, specs)
  local parent = data .. "/packages"
  local tag = specs.da.pin.value:gsub("[^a-z0-9_-]", function(c) return ("%%%02x"):format(c:byte()) end)
  local runtime = parent .. "/nefor/commit-" .. specs.nefor.pin.value
  local classifier = parent .. "/da/tag-" .. tag
  return {
    root = parent,
    lock = parent .. "/prepared.lock",
    runtime = { path = runtime, roots = { lua = runtime .. "/lua", mag = runtime .. "/mag" } },
    classifier = { path = classifier, roots = { bin = classifier .. "/bin" } },
  }
end

local function fingerprint(selection, specs)
  local rows = { "nefor-example-prepared/v1", specs.nefor.repo, specs.nefor.pin.value,
    specs.da.repo, specs.da.pin.value, specs.classifier_version }
  local function add_file(path, label)
    local digest, err = fs.sha256_file(path)
    if not digest then return nil, err end
    rows[#rows + 1] = "file " .. digest .. " " .. string.format("%q", label)
    return true
  end
  local function entries(path)
    if fs.is_symlink(path) then return nil, "unexpected symlink: " .. path end
    local found, err = fs.list_dir(path)
    if not found then return nil, err end
    table.sort(found, function(a, b) return a.name < b.name end)
    return found
  end
  local function tree(path, label)
    local children, err = entries(path)
    if not children then return nil, err end
    rows[#rows + 1] = "directory " .. string.format("%q", label)
    for _, child in ipairs(children) do
      local add = child.is_dir and tree or add_file
      local ok
      ok, err = add(path .. "/" .. child.name, label .. "/" .. child.name)
      if not ok then return nil, err end
    end
    return true
  end
  local runtime, classifier = selection.runtime.path, selection.classifier.path
  for _, dir in ipairs({ selection.root, selection.root .. "/nefor", selection.root .. "/da",
    runtime, classifier, classifier .. "/bin" }) do
    if not fs.is_dir(dir) or fs.is_symlink(dir) then return nil, "expected directory: " .. dir end
  end
  for _, dir in ipairs({ "lua", "mag" }) do
    local ok, err = tree(runtime .. "/" .. dir, dir)
    if not ok then return nil, err end
  end
  local plugins, err = entries(runtime .. "/plugins")
  if not plugins then return nil, err end
  for _, plugin in ipairs(plugins) do
    local relative = "plugins/" .. plugin.name .. "/lua"
    if plugin.is_dir and fs.is_dir(runtime .. "/" .. relative) then
      if fs.is_symlink(runtime .. "/plugins/" .. plugin.name) then return nil, "unexpected symlink: " .. plugin.name end
      local ok
      ok, err = tree(runtime .. "/" .. relative, relative)
      if not ok then return nil, err end
    end
  end
  local executable = classifier .. "/bin/da"
  if not fs.is_executable(executable) then return nil, "missing executable: " .. executable end
  local ok
  ok, err = add_file(executable, "da/bin/da")
  if not ok then return nil, err end
  return table.concat(rows, "\n") .. "\n"
end

function M.verify(selection, specs)
  if not fs.is_regular_file(selection.lock) then return nil, "expected prepared lock: " .. selection.lock end
  local file, err = io.open(selection.lock, "rb")
  if not file then return nil, err end
  local expected
  expected, err = fingerprint(selection, specs)
  -- Read no more than one byte past the expected length; equality is exact.
  local actual = expected and file:read(#expected + 1)
  file:close()
  if not expected then return nil, err end
  if actual ~= expected then return nil, "prepared lock does not match installed material: " .. selection.lock end
  return true
end

function M.publish(selection, specs)
  local contents, err = fingerprint(selection, specs)
  if not contents then return nil, err end
  local status = fs.create_file(selection.lock, contents)
  if not status.ok then return nil, status.error end
  return true
end

return M
