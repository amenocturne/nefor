-- The write tool judges the destination reported by the backend after native
-- resolution. Additional folders, if configured, must be canonical paths.
local M = {}

function M.new(cwd, additions)
  local folders = { cwd }
  for _, folder in ipairs(additions) do folders[#folders + 1] = folder end
  for i, folder in ipairs(folders) do
    assert(folder:sub(1, 1) == '/', 'write folders must be absolute')
    folders[i] = folder:gsub('/+$', '') .. '/'
  end
  return { cwd = cwd, decide = function(resolved)
    for _, folder in ipairs(folders) do
      if resolved:sub(1, #folder) == folder then return 'safe' end
    end
    return 'denied', 'the resolved destination is outside the configured write folders'
  end }
end

return M
