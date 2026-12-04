-- Shared engine and TUI preferences. The engine alone builds the provider actors
-- in the example root init.lua; this file reads local preferences for both.
--
-- Providers:
--   * mock    — default local scripted provider.
--   * chatgpt — opt in with NEFOR_ENABLE_CHATGPT=1.
--   * ollama  — opt in with NEFOR_ENABLE_OLLAMA=1; openai-provider
--               against http://localhost:11434.
--   * openrouter — opt in with NEFOR_ENABLE_OPENROUTER=1; authentication
--                  uses openai-provider's OPENAI_PROVIDER_API_KEY input.
--
-- Enabled providers register on the bus, so the `/model` picker shows
-- entries from each.

local M = {}

local function read_local_options()
  local path = package.searchpath("config.local", package.path)
  if not path then return {} end
  local chunk, err = loadfile(path)
  if not chunk then return nil, { code = "invalid_local_config", message = err } end
  local ok, options = pcall(chunk)
  if not ok then
    local detail = type(options) == "string" and options or ("threw a " .. type(options) .. " error")
    -- Keep startup diagnostics on one stderr line.
    detail = detail:gsub("\r", "\\r"):gsub("\n", "\\n")
    return nil, { code = "invalid_local_config", message = path .. ": " .. detail }
  end
  if type(options) ~= "table" then
    return nil, { code = "invalid_local_config", message = path .. ": must return a table" }
  end
  return options
end

local local_options, local_options_err = read_local_options()
if local_options_err then
  M.startup_error = local_options_err
  return M
end

local DEFAULT_REASONING_EFFORT = local_options.reasoning_effort or "xhigh"

local function env_truthy(name)
  local v = os.getenv(name)
  return v == "1" or v == "true" or v == "TRUE" or v == "yes" or v == "YES"
end

local DEFAULT_PROVIDER = local_options.provider or os.getenv("NEFOR_DEFAULT_PROVIDER") or "mock-plugin"
local DEFAULT_MODEL    = local_options.model or os.getenv("NEFOR_DEFAULT_MODEL")
  or (DEFAULT_PROVIDER == "chatgpt" and "gpt-5.6-sol") or "mock-model"

local extra_providers = local_options.extra_providers
if extra_providers ~= nil then
  local valid = type(extra_providers) == "table"
  if valid then
    local count = 0
    for i, provider in pairs(extra_providers) do
      count = count + 1
      if math.type(i) ~= "integer" or i < 1 or i > #extra_providers
        or type(provider) ~= "table" or type(provider.kind) ~= "string" or provider.kind == ""
        or type(provider.name) ~= "string" or provider.name == "" then
        valid = false
        break
      end
    end
    valid = valid and count == #extra_providers
  end
  if not valid then
    M.startup_error = { code = "invalid_local_config", message = "extra_providers must be a list of named provider specifications" }
    return M
  end
end

M.active = {
  extra_providers = extra_providers,
  inspector_result_timeout_ms = local_options.inspector_result_timeout_ms or 5000,
  skills_folders = local_options.skills_folders,
  classifier_args = local_options.classifier_args,
  default_provider = DEFAULT_PROVIDER,
  default_model    = DEFAULT_MODEL,
  default_reasoning_effort = DEFAULT_REASONING_EFFORT,
  lead_reasoning_effort = DEFAULT_REASONING_EFFORT,

  usage = {
    command_ids = { "chatgpt/subscription", "openrouter/session-total" },
    statusline_ids = { "chatgpt/subscription", "openrouter/session-total" },
    -- The supervised TUI retains account values across engine replacement; session values are
    -- cleared until their owning provider reconstructs or reports them.
    account_ids = { "chatgpt/subscription" },
    session_ids = { "openrouter/session-total" },
  },
  enabled_providers = {
    chatgpt = DEFAULT_PROVIDER == "chatgpt" or local_options.chatgpt or env_truthy("NEFOR_ENABLE_CHATGPT"),
    openrouter = DEFAULT_PROVIDER == "openrouter" or local_options.openrouter or env_truthy("NEFOR_ENABLE_OPENROUTER"),
    ollama = DEFAULT_PROVIDER == "ollama" or local_options.ollama or env_truthy("NEFOR_ENABLE_OLLAMA"),
  },

}

return M
