-- Where files may be written: in the folder nefor was started in, in those of
-- config/settings.lua, and by an agent of a workflow in its own (lua/libs/lead-workflow). The
-- program that writes says where a path really leads, with every symbolic link followed, and
-- that is compared.
local M = {}

-- The real path of a folder, or nothing and why not.
function M.resolve(folder)
  if folder == "~" or folder:sub(1, 2) == "~/" then folder = os.getenv("HOME") .. folder:sub(2) end
  local real, err = nefor.fs.canonical_dir(folder)
  if not real then return nil, err end
  return real:gsub("/+$", "") .. "/"
end

-- `more` are those of the settings, which are checked by now (settings.lua), and
-- `folder_of(call)` gives the folder of the agent that makes a call.
function M.new(cwd, more, folder_of)
  local allowed = { assert(M.resolve(cwd)) }
  for _, folder in ipairs(more) do allowed[#allowed + 1] = assert(M.resolve(folder)) end
  return { cwd = cwd, decide = function(path)
    for _, folder in ipairs(allowed) do
      if path:sub(1, #folder) == folder then return "safe" end
    end
    return "denied", "the resolved destination is outside the configured write folders"
  end, own_folder = function(call)
    local folder = folder_of(call)
    return folder and M.resolve(folder)
  end }
end

return M
