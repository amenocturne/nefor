-- The synchronous classifier adapter. A classification outcome is not
-- an authorization decision: in particular, unavailable must never ask.
local M = {}

function M.new(path, check, args_by_policy)
  local verified = false

  local function probe()
    if verified then return end
    if check then
      check(path)
    else
      local _, err = nefor.engine.exec { path, "--version" }
      if err then error("configured command classifier is unusable at " .. path .. ": " .. err, 0) end
    end
    verified = true
  end

  local function classify(policy, command)
    probe()
    local result, err = nefor.engine.exec({ path, table.unpack(args_by_policy[policy]) }, { stdin = command })
    if not result or result.signal then error(err, 0) end
    if result.code == 0 then return "safe" end
    if result.code == 1 then return "unsure" end
    if result.code == 2 then return "denied" end
    local stderr = result.stderr or ""
    error("the classifier exited with the unknown status " .. tostring(result.code)
      .. (stderr ~= "" and ": " .. stderr or ""), 0)
  end

  return {
    classify = function(policy, command)
      local ok, outcome = pcall(classify, policy, command)
      if not ok then return "unavailable", tostring(outcome) end
      return outcome
    end,
    reset = function() verified = false end,
  }
end

return M
