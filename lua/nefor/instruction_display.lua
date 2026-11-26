local M = {}

local function append_group(lines, title, files)
  if #files == 0 then return end
  lines[#lines + 1] = ""
  lines[#lines + 1] = title
  for _, file in ipairs(files) do
    lines[#lines + 1] = "- " .. file.relative_path
  end
end

function M.format_discovery(result)
  if type(result) ~= "table" then return "No instruction files found." end
  if type(result.files) ~= "table" or #result.files == 0 then
    return "No instruction files found for " .. tostring(result.root or ".") .. "."
  end

  local unread = {}
  local read = {}
  for _, file in ipairs(result.files) do
    if file.status == "read" then
      read[#read + 1] = file
    else
      unread[#unread + 1] = file
    end
  end

  local lines = {
    "Instruction files for " .. tostring(result.root),
    "status: " .. tostring(result.status),
  }
  append_group(lines, "unread", unread)
  append_group(lines, "read", read)
  if result.status and result.status:match("^truncated results") then
    lines[#lines + 1] = ""
    lines[#lines + 1] =
      "Hint: call again with scope=\"subfolders\" on a narrower path."
  end
  return table.concat(lines, "\n")
end

function M.format_reminder(result)
  if type(result) ~= "table" or type(result.files) ~= "table" or #result.files == 0 then
    return nil
  end
  return "Local instruction files available for " .. tostring(result.root) ..
         "\n" .. "status: " .. tostring(result.status) ..
         "\n\n" .. M.format_discovery(result):gsub("^Instruction files for [^\n]+\nstatus: [^\n]+\n\n?", "") ..
         "\n\nContents are not loaded automatically. Read any that seem relevant."
end

return M
