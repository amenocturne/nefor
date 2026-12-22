-- Checks that an installed `da` executable is the release a composition expects.

local M = {}

local function command_output(label, result)
  if type(result) ~= "table" then return "" end
  local lines = {}
  if result.stdout and result.stdout ~= "" then
    lines[#lines + 1] = label .. " stdout: " .. result.stdout
  end
  if result.stderr and result.stderr ~= "" then
    lines[#lines + 1] = label .. " stderr: " .. result.stderr
  end
  return table.concat(lines, "\n")
end

local function append_output(message, ...)
  local details = {}
  for _, detail in ipairs({ ... }) do
    if detail ~= "" then details[#details + 1] = detail end
  end
  if #details == 0 then return message end
  return message .. ":\n" .. table.concat(details, "\n")
end

local function exact_version(version)
  return type(version) == "string" and version:match("^%d+%.%d+%.%d+$") ~= nil
end

-- Returns the version and path, or nil and what is wrong.
function M.verify_version(path, expected_version)
  if type(path) ~= "string" or path == "" then
    return nil, "da version: executable path must be a non-empty string"
  end
  if not exact_version(expected_version) then
    return nil, "da version: expected version must be an exact release version"
  end
  local result, err = nefor.engine.exec { path, "--version" }
  local output = type(result) == "table" and result.stdout or nil
  local trimmed = type(output) == "string" and output:match("^%s*(.-)%s*$") or ""
  local actual = trimmed:match("^da (%d+%.%d+%.%d+)$")
  if err or actual ~= expected_version then
    return nil, append_output(
      "da version verification failed at " .. path .. ": expected da " .. expected_version ..
        ", actual " .. string.format("%q", trimmed) ..
        " (exit " .. tostring(type(result) == "table" and result.code or nil) .. ")",
      result and command_output("--version", result) or err
    )
  end
  return { version = actual, executable = path }
end

return M
