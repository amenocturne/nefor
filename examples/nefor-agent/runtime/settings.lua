-- The settings of this start: config/settings.lua, changed by the environment, and that
-- by config/local.lua, which only this machine has.
local M = {}

local ENVIRONMENT = {
  provider = "NEFOR_DEFAULT_PROVIDER",
  model = "NEFOR_DEFAULT_MODEL",
  sessions_folder = "NEFOR_SESSIONS_DIR",
  startup_timeout_ms = "NEFOR_STARTUP_TIMEOUT_MS",
}

local function invalid(message) return nil, { code = "invalid_local_config", message = message } end

local function read_local()
  local path = package.searchpath("config.local", package.path)
  if not path then return {} end
  local chunk, syntax = loadfile(path)
  if not chunk then return invalid(syntax) end
  local ok, own = pcall(chunk)
  if not ok then
    local problem = type(own) == "string" and own or ("threw a %s error"):format(type(own))
    -- What goes wrong before the chat starts is said in one line.
    return invalid(path .. ": " .. problem:gsub("\r", "\\r"):gsub("\n", "\\n"))
  end
  if type(own) ~= "table" then return invalid(path .. ": must return a table") end
  return own
end

local function are_providers(list)
  if type(list) ~= "table" then return false end
  local count = 0
  for i, provider in pairs(list) do
    count = count + 1
    if not list[count] or type(i) ~= "number" or type(provider) ~= "table"
        or type(provider.name) ~= "string" or provider.name == ""
        or type(provider.kind) ~= "string" or provider.kind == "" then return false end
  end
  return true
end

function M.resolve(defaults)
  local own, err = read_local()
  if err then return nil, err end
  local settings, chosen = {}, {}
  for name, variable in pairs(ENVIRONMENT) do
    local value = os.getenv(variable)
    if value ~= "" then chosen[name] = value end
  end
  chosen.startup_timeout_ms = tonumber(chosen.startup_timeout_ms)
  for name, value in pairs(own) do chosen[name] = value end
  for name, value in pairs(defaults) do settings[name] = value end
  for name, value in pairs(chosen) do settings[name] = value end

  if type(settings.provider) ~= "string" or settings.provider == "" then
    return invalid("Choose a non-empty default provider name")
  end
  if settings.extra_providers ~= nil and not are_providers(settings.extra_providers) then
    return invalid("extra_providers must be a list of named provider specifications")
  end
  settings.model = chosen.model or settings.provider_models[settings.provider] or settings.model
  return settings
end

return M
