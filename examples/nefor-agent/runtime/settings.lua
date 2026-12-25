-- The settings of this start, checked: config/settings.lua, changed by the environment,
-- then by config/local.lua, which only this machine has, then by the command line.
--
-- A mistake in one of them would show much later, or never. So each setting says here
-- what it can be, and a wrong or misspelt one stops the start.
local approval = require("nefor.tool_approval")
local compaction = require("nefor.compaction_policy")
local write_folders = require("runtime.write_folders")

local M = {}

-- === What a setting can be ===
--
-- A check gives nothing when the value is right, and otherwise what it must be.

local function text(value)
  if type(value) ~= "string" or value == "" then return "must be a text that isn't empty" end
end

local function milliseconds(value)
  if type(value) ~= "number" or not (value > 0 and value < math.huge) then return "must be a number above 0" end
end

local function whole_number(value)
  if math.type(value) ~= "integer" or value < 1 then return "must be a whole number above 0" end
end

local function list_of(what, right)
  return function(value)
    local problem = "must be a list of " .. what
    if type(value) ~= "table" then return problem end
    local count = 0
    for _ in pairs(value) do count = count + 1 end
    if count ~= #value then return problem end
    for _, item in ipairs(value) do
      if not right(item) then return problem end
    end
  end
end

local function is_text(value) return text(value) == nil end

local function models(value)
  local problem = 'must have a model for each provider, like { chatgpt = "gpt-5.5" }'
  if type(value) ~= "table" then return problem end
  for provider, model in pairs(value) do
    if not is_text(provider) or not is_text(model) then return problem end
  end
end

local function effort(value)
  local known = { none = true, low = true, medium = true, high = true, xhigh = true }
  if not known[value] then return "must be none, low, medium, high or xhigh" end
end

local function compaction_policy(value)
  if not compaction.validate(value) then
    return 'must be { kind = "Disabled" } or { soft_percent = 60, step_percent = 10, hard_percent = 90 },'
      .. " with 0 < soft_percent < hard_percent <= 100"
  end
end

-- What the config thinks of a step: a word, or a word and a reason.
local function judgement(value)
  if type(value) == "function" then return end
  local result, reason = value, nil
  if type(value) == "table" then result, reason = value[1], value[2] end
  if approval.check_decision(result, reason) then
    return 'must be "safe", or "unsure" or "denied" with a reason, like { "unsure", "it creates a branch" }'
  end
end

local absolute = list_of("folders that are absolute or start with ~/", function(folder)
  return is_text(folder) and (folder:sub(1, 1) == "/" or folder == "~" or folder:sub(1, 2) == "~/")
end)

local function existing_folders(value)
  local problem = absolute(value)
  if problem then return problem end
  for _, folder in ipairs(value) do
    if not write_folders.resolve(folder) then return "has a folder that doesn't exist: " .. folder end
  end
end

local function absolute_or_false(value)
  if value ~= false and not (is_text(value) and value:sub(1, 1) == "/") then return "must be an absolute folder, or false" end
end

local LIMITS = {
  result_bytes = whole_number,
  preview_bytes = whole_number,
  round_bytes = whole_number,
  mentioned_file_bytes = whole_number,
  instruction_files = whole_number,
  command_output_bytes = whole_number,
  edited_file_bytes = whole_number,
  image_file_bytes = whole_number,
  sent_image_bytes = whole_number,
  invalid_answers = whole_number,
  answer_corrections = whole_number,
  classifier_ms = milliseconds,
  remembered_prompts = whole_number,
}

local function limits(value)
  if type(value) ~= "table" then return "must be a table" end
  for name, limit in pairs(value) do
    if not LIMITS[name] then return ("has no limit `%s`"):format(name) end
    local problem = LIMITS[name](limit)
    if problem then return ("has a wrong `%s`: it %s"):format(name, problem) end
  end
end

local CHECKS = {
  provider = text,
  models = models,
  reasoning_effort = effort,
  compaction_policy = compaction_policy,
  skills_folders = list_of("folders", is_text),
  sessions_folder = text,
  pasted_images_folder = absolute_or_false,
  write_folders = existing_folders,
  create_worktree = judgement,
  open_worktree = judgement,
  limits = limits,
}

-- Only config/local.lua and the environment have these.
local LOCAL_CHECKS = {
  model = text, -- for the chosen provider, instead of its entry in `models`
  extra_providers = list_of("providers, each with a name and a kind (config/providers.lua)", function(provider)
    return type(provider) == "table" and is_text(provider.name) and is_text(provider.kind)
  end),
}

local ENVIRONMENT = {
  provider = "NEFOR_DEFAULT_PROVIDER",
  model = "NEFOR_DEFAULT_MODEL",
  sessions_folder = "NEFOR_SESSIONS_DIR",
}

-- === Putting them together ===

local function invalid(where, message)
  return nil, { code = "invalid_setting", message = where .. ": " .. message }
end

local function read_local()
  local path = package.searchpath("config.local", package.path)
  if not path then return {} end
  local function broken(message) return nil, { code = "invalid_local_config", message = message } end
  local chunk, syntax = loadfile(path)
  if not chunk then return broken(syntax) end
  local ok, own = pcall(chunk)
  if not ok then
    local problem = type(own) == "string" and own or ("threw a %s error"):format(type(own))
    -- What goes wrong before the chat starts is said in one line.
    return broken(path .. ": " .. problem:gsub("\r", "\\r"):gsub("\n", "\\n"))
  end
  if type(own) ~= "table" then return broken(path .. ": must return a table") end
  return own
end

-- Each place names only the limits that it changes.
local function add_limits(before, changed)
  local all = {}
  for name, limit in pairs(before or {}) do all[name] = limit end
  for name, limit in pairs(changed) do all[name] = limit end
  return all
end

-- `defaults` is config/settings.lua, `catalog` config/providers.lua, and `launch` what
-- the command line says (launch_arguments.lua).
function M.resolve(defaults, catalog, launch)
  local own, own_err = read_local()
  if not own then return nil, own_err end
  local said = {} -- what each place says; the later ones win
  local function set(name, value, where) said[#said + 1] = { name = name, value = value, where = where } end

  for name, value in pairs(defaults) do
    if not CHECKS[name] then
      local instead = name == "model" and "; `models` has the model of each provider" or ""
      return invalid("config/settings.lua", ("there is no setting `%s`%s"):format(name, instead))
    end
    set(name, value, "config/settings.lua")
  end
  for name in pairs(CHECKS) do
    if defaults[name] == nil and name ~= "reasoning_effort" then return invalid("config/settings.lua", ("`%s` is missing"):format(name)) end
  end

  for name, variable in pairs(ENVIRONMENT) do
    local value = os.getenv(variable)
    if value and value ~= "" then
      set(name, value, variable)
    end
  end

  -- `<name of a provider> = true` starts that provider too (config/providers.lua).
  local starts = {}
  for _, provider in ipairs(catalog) do starts[tostring(provider.name)] = true end
  for name, value in pairs(own) do
    if starts[name] then
      if type(value) ~= "boolean" then return invalid("config/local.lua", ("`%s` must be true or false"):format(name)) end
    elseif not (CHECKS[name] or LOCAL_CHECKS[name]) then
      return invalid("config/local.lua", ("there is no setting `%s`"):format(tostring(name)))
    end
    set(name, value, "config/local.lua")
  end

  if launch.provider then set("provider", launch.provider, "--model") end
  if launch.model then set("model", launch.model, "--model") end
  if launch.effort then set("reasoning_effort", launch.effort, "--effort") end

  local settings = {}
  for _, each in ipairs(said) do
    local name = each.name
    local check = CHECKS[name] or LOCAL_CHECKS[name]
    local problem = check and check(each.value)
    if problem then return invalid(each.where, ("`%s` %s"):format(name, problem)) end
    settings[name] = name == "limits" and add_limits(settings.limits, each.value) or each.value
    -- To say where a provider that doesn't exist was named.
    if name == "provider" then settings.provider_from = each.where end
  end
  for name in pairs(LIMITS) do
    if not settings.limits[name] then
      return invalid("config/settings.lua", ("`limits` has no `%s`"):format(name))
    end
  end
  settings.model = settings.model or settings.models[settings.provider]
  return settings
end

return M
