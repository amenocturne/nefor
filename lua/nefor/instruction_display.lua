-- What an agent is told about instruction files. `found` is what lua/libs/instruction-files
-- finds: `{ root, total, truncated, files = { { relative_path, read } } }`.
local M = {}

local function add_group(lines, title, files)
  if #files == 0 then return end
  lines[#lines + 1] = ""
  lines[#lines + 1] = title
  for _, file in ipairs(files) do lines[#lines + 1] = "- " .. file.relative_path end
end

local function listing(head, found)
  local status = "all files shown"
  if found.truncated then
    status = "truncated results, shown first " .. #found.files .. " out of " .. found.total
  end
  local lines, read, unread = { head .. " " .. found.root, "status: " .. status }, {}, {}
  for _, file in ipairs(found.files) do
    local group = file.read and read or unread
    group[#group + 1] = file
  end
  add_group(lines, "unread", unread)
  add_group(lines, "read", read)
  if found.truncated then
    lines[#lines + 1] = ""
    lines[#lines + 1] = "Hint: call again with scope=\"subfolders\" on a narrower path."
  end
  return table.concat(lines, "\n")
end

-- The answer to an agent that asked.
function M.format_discovery(found)
  if #found.files == 0 then return "No instruction files found for " .. found.root .. "." end
  return listing("Instruction files for", found)
end

-- For an agent that begins to use a folder with some.
function M.format_reminder(found)
  return listing("Local instruction files available for", found)
    .. "\n\nContents are not loaded automatically. Read any that seem relevant."
end

return M
