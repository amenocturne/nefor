-- The synchronous classifier adapter. A classification outcome is not
-- an authorization decision: in particular, unavailable must never ask.
local M = {}

local OUTCOMES = { [0] = "safe", [1] = "unsure", [2] = "denied" }

function M.new(path, check)
  local verified = false

  local function probe()
    local _, err
    if check then
      _, err = check(path)
    else
      _, err = nefor.engine.exec { path, "--version" }
      err = err and ("configured command classifier is unusable at " .. path .. ": " .. err)
    end
    verified = err == nil
    return err
  end

  -- An outcome, or nil and why there is none.
  return function(args, command)
    local unusable = not verified and probe()
    if unusable then return nil, unusable end
    local result, err = nefor.engine.exec({ path, table.unpack(args) }, { stdin = command })
    if not result or result.signal then return nil, err end
    local outcome = OUTCOMES[result.code]
    if outcome then return outcome end
    local stderr = result.stderr or ""
    return nil, "the classifier exited with the unknown status " .. tostring(result.code)
      .. (stderr ~= "" and ": " .. stderr or "")
  end
end

return M
