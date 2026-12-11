-- Resolve the example's machine-local preferences once per startup. The
-- caller selects the stock defaults; this module owns no stock settings.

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

function M.resolve(defaults)
  local local_options, err = read_local_options()
  if err then return nil, err end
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
      return nil, { code = "invalid_local_config", message = "extra_providers must be a list of named provider specifications" }
    end
  end

  local provider = local_options.provider or os.getenv("NEFOR_DEFAULT_PROVIDER") or defaults.provider
  if type(provider) ~= "string" or provider == "" then
    return nil, { code = "invalid_local_config", message = "Choose a non-empty default provider name" }
  end
  return {
    default_provider = provider,
    default_model = local_options.model or os.getenv("NEFOR_DEFAULT_MODEL")
      or defaults.provider_models[provider] or defaults.model,
    default_reasoning_effort = local_options.reasoning_effort or defaults.reasoning_effort,
    extra_providers = extra_providers,
    local_options = local_options,
  }
end

return M
