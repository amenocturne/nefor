-- Where files may be written: in the folder nefor was started in, and in those of
-- config/settings.lua. The program that writes says where a path really leads, with every
-- symbolic link followed, and that is compared.
local M = {}

local function resolve(folder)
  if folder == "~" or folder:sub(1, 2) == "~/" then folder = os.getenv("HOME") .. folder:sub(2) end
  assert(folder:sub(1, 1) == "/", "write folders must be absolute: " .. folder)
  local real, err = nefor.fs.canonical_dir(folder)
  assert(real, ("cannot resolve write folder %s: %s"):format(folder, err))
  return real:gsub("/+$", "") .. "/"
end

function M.new(cwd, more)
  local allowed = { resolve(cwd) }
  for _, folder in ipairs(more) do allowed[#allowed + 1] = resolve(folder) end
  return { cwd = cwd, decide = function(path)
    for _, folder in ipairs(allowed) do
      if path:sub(1, #folder) == folder then return "safe" end
    end
    return "denied", "the resolved destination is outside the configured write folders"
  end }
end

return M
