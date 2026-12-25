-- What an agent is told about instruction files. `found` is what lua/libs/instruction-files
-- finds: `{ root, total, truncated, files = { { path, read } } }`. A `path` that isn't absolute
-- begins in `root`.
local M = {}

local function add_group(lines, files, title)
  if #files == 0 then return end
  lines[#lines + 1] = ""
  if title then lines[#lines + 1] = title end
  for _, file in ipairs(files) do lines[#lines + 1] = "- " .. file.path end
end

local function listing(head, found, add_files)
  local status = "all files shown"
  if found.truncated then
    status = "truncated results, shown first " .. #found.files .. " out of " .. found.total
  end
  local lines = { head .. " " .. found.root, "status: " .. status }
  add_files(lines, found.files)
  if found.truncated then
    lines[#lines + 1] = ""
    lines[#lines + 1] = "Hint: call again with scope=\"subfolders\" on a narrower path."
  end
  return table.concat(lines, "\n")
end

local function add_by_read(lines, files)
  local read, unread = {}, {}
  for _, file in ipairs(files) do
    local group = file.read and read or unread
    group[#group + 1] = file
  end
  add_group(lines, unread, "unread")
  add_group(lines, read, "read")
end

-- The answer to an agent that asked.
function M.format_discovery(found)
  if #found.files == 0 then return "No instruction files found for " .. found.root .. "." end
  return listing("Instruction files for", found, add_group)
end

-- For an agent that begins to use a folder with some. It can have read some of them already.
function M.format_reminder(found)
  return listing("Local instruction files available for", found, add_by_read)
    .. "\n\nContents are not loaded automatically. Read any that seem relevant."
end

return M
