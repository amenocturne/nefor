-- Compare the backend's resolved destination to physically resolved roots.
-- The example agent adds none; an alternate composition can explicitly add roots.
local M = {}

local function root_prefix(folder)
  assert(type(folder) == 'string' and folder ~= '', 'write folder must be a non-empty path')
  if folder == '~' or folder:sub(1, 2) == '~/' then
    local home = os.getenv('HOME')
    assert(type(home) == 'string' and home:sub(1, 1) == '/', 'write folder tilde requires an absolute HOME')
    folder = home .. folder:sub(2)
  end
  assert(folder:sub(1, 1) == '/', 'write folders must be absolute')
  local resolved, err = nefor.fs.canonical_dir(folder)
  assert(resolved, ('cannot resolve write folder %s: %s'):format(folder, err))
  return resolved:gsub('/+$', '') .. '/'
end

function M.new(cwd, additions)
  local folders = { root_prefix(cwd) }
  for _, folder in ipairs(additions) do folders[#folders + 1] = root_prefix(folder) end
  return { cwd = cwd, decide = function(resolved)
    for _, folder in ipairs(folders) do
      if resolved:sub(1, #folder) == folder then return 'safe' end
    end
    return 'denied', 'the resolved destination is outside the configured write folders'
  end }
end

return M
