-- Which models the agents of a run can use, as a config says it: `profiles` by name, each
-- { provider, model, reasoning_effort, provider_options }. A copy stays as it is when the
-- config changes its settings.

local json_data = require("nefor.json_copy")

local M = {}

local FIELDS = { provider = true, model = true, reasoning_effort = true, provider_options = true }

local function nonempty(value) return type(value) == "string" and value ~= "" end

local function copy_json_object(value, label)
  if type(value) ~= "table" then return nil, label .. " must be a JSON object when present" end
  local encoded = nefor.json.encode(value)
  if not encoded then return nil, label .. " must contain only JSON values" end
  local copy = nefor.json.decode(encoded)
  if json_data.is_array(copy) then return nil, label .. " must be a JSON object when present" end
  return copy
end

local function copy_model(source, label)
  if type(source) ~= "table" then return nil, label .. " must be a table" end
  local copy = {}
  for name, value in pairs(source) do
    if not FIELDS[name] then return nil, label .. " has unknown field " .. tostring(name) end
    copy[name] = value
  end
  if not nonempty(copy.provider) then return nil, label .. " provider must be a non-empty string" end
  if not nonempty(copy.model) then return nil, label .. " model must be a non-empty string" end
  if copy.reasoning_effort ~= nil and not nonempty(copy.reasoning_effort) then
    return nil, label .. " reasoning_effort must be a non-empty string when present"
  end
  if copy.provider_options ~= nil then
    local problem
    copy.provider_options, problem = copy_json_object(copy.provider_options, label .. " provider_options")
    if problem then return nil, problem end
  end
  return copy
end

-- Returns nil and what is wrong with a snapshot that isn't right.
function M.copy(snapshot)
  if type(snapshot) ~= "table" then return nil, "model snapshot callback must return a table" end
  for name in pairs(snapshot) do
    if name ~= "profiles" then return nil, "model snapshot has unknown field " .. tostring(name) end
  end
  if type(snapshot.profiles) ~= "table" then return nil, "model snapshot profiles must be a table" end
  local profiles = {}
  for name, model in pairs(snapshot.profiles) do
    if type(name) ~= "string" or name == "" then
      return nil, "model snapshot profile names must be non-empty strings"
    end
    local problem
    profiles[name], problem = copy_model(model, ("model snapshot profile %q"):format(name))
    if problem then return nil, problem end
  end
  return { profiles = profiles }
end

return M
