-- A wrong setting stops the start with a message that names it and where it was set.
local fs = {
  data_root = function() return "/data" end,
  canonical_dir = function(folder) if folder ~= "/no-such-folder" then return folder end end,
}
local log = { warn = function() end, error = function() end }
nefor.fs, nefor.log = fs, log
local config = assert(rawget(_G, "root")) .. "/examples/nefor-agent"
package.path = config .. "/?.lua;" .. package.path

local defaults = dofile(config .. "/config/settings.lua")
local catalog = dofile(config .. "/config/providers.lua")
local settings, providers = require("runtime.settings"), require("runtime.providers")

local function with(changes)
  local copy = {}
  for name, value in pairs(defaults) do copy[name] = value end
  for name, value in pairs(changes) do copy[name] = value end
  return copy
end

-- Start with what each place says: `settings`, `own` (config/local.lua), `variables` of the
-- environment, `launch` (the command line), and `catalog` (config/providers.lua).
local own_file = os.tmpname()
local searchpath, getenv = package.searchpath, os.getenv
local function start(given)
  local file = assert(io.open(own_file, "w"))
  file:write(given.own or "return {}")
  file:close()
  local function find_config(name, ...) return name == "config.local" and own_file or searchpath(name, ...) end
  local function variable(name) return (given.variables or {})[name] end
  package.searchpath, os.getenv = find_config, variable
  local resolved, err = settings.resolve(with(given.settings or {}), given.catalog or catalog, given.launch or {})
  if resolved then
    local _
    _, err = providers.choose(given.catalog or catalog, resolved)
  end
  package.searchpath, os.getenv = searchpath, getenv
  return resolved, err
end

local function refused(given, ...)
  local _, err = start(given)
  assert(err, "started in spite of: " .. ...)
  for _, part in ipairs({ ... }) do
    assert(err.message:find(part, 1, true), ("%q isn't in %q"):format(part, err.message))
  end
end

-- A wrong value for each setting.
local WRONG = {
  provider = { 3, "" }, models = { "gpt-5.5", { chatgpt = 5 }, { "gpt-5.5" } }, reasoning_effort = { "max", 3 },
  compaction_policy = { "Disabled", { kind = "Off" }, { soft_percent = 90, step_percent = 10, hard_percent = 60 } },
  limits = { 5, { result_bytes = "5" }, { invalid_answers = 0 }, { preview_bytes = 2.5 }, { classifier_ms = 0 }, { most = 5 } },
  skills_folders = { ".claude", { 3 }, { a = "x" } }, sessions_folder = { false, {} },
  pasted_images_folder = { true, "", "images" },
  write_folders = { "~/notes", { "notes" }, { 3 }, { "/no-such-folder" } },
}
for name in pairs(defaults) do assert(WRONG[name], "no wrong value here for " .. name) end
for name, values in pairs(WRONG) do
  for _, value in ipairs(values) do refused({ settings = { [name] = value } }, "config/settings.lua: ", "`" .. name .. "`") end
end
refused({ settings = { provder = "chatgpt" } }, "config/settings.lua: there is no setting `provder`")
refused({ settings = { model = "gpt-5.5" } }, "there is no setting `model`", "`models`")
refused({ settings = { limits = { result_bytes = 5 } } }, "config/settings.lua: `limits` has no `")
refused({ own = "return { limits = { result_byte = 5 } }" }, "config/local.lua: `limits` has no limit `result_byte`")
refused({ settings = { provider = "chatgtp" } }, 'config/settings.lua: there is no provider "chatgtp"',
  "chatgpt, mock-plugin, ollama")
refused({ settings = { provider = "openrouter" } }, '`models` has no model for the provider "openrouter"')

-- The other places.
refused({ own = 'return { provder = "chatgpt" }' }, "config/local.lua: there is no setting `provder`")
refused({ own = 'return { write_folders = "~/notes" }' }, "config/local.lua: `write_folders`")
refused({ own = 'return { chatgpt = "yes" }' }, "config/local.lua: `chatgpt` must be true or false")
refused({ own = "return { model = 5 }" }, "config/local.lua: `model`")
refused({ own = 'return { extra_providers = { { name = "lab" } } }' }, "config/local.lua: `extra_providers`")
refused({ own = 'return { extra_providers = { { name = "lab", kind = "openai" } } }' },
  '`extra_providers`: "lab" needs a `base_url`')
refused({ own = 'return { extra_providers = { { name = "ollama", kind = "openai", base_url = "x" } } }' },
  'two providers are called "ollama"')
refused({ own = 'return { extra_providers = { { name = "lab", kind = "openai", base_url = "x", usage_id = "lab/cost" } } }' },
  '"lab" has a `usage_id`')
refused({ variables = { NEFOR_DEFAULT_PROVIDER = "nobody" } }, 'NEFOR_DEFAULT_PROVIDER: there is no provider "nobody"')
refused({ launch = { provider = "nobody", model = "x" } }, '--model: there is no provider "nobody"')
refused({ catalog = { { name = "a", kind = "mocked" } } }, 'config/providers.lua: "a" has the kind "mocked"')
refused({ catalog = { { name = "a", kind = "mock", mock_script = "x" }, { name = "a", kind = "chatgpt" } } },
  'config/providers.lua: two providers are called "a"')
refused({ catalog = { { kind = "mock" } } }, "config/providers.lua: every provider needs a name")

-- Which place wins, and that the model goes with the provider.
local function runs(given, provider, model)
  local resolved, err = start(given)
  assert(resolved and not err, err and err.message)
  assert(resolved.provider == provider and resolved.model == model, resolved.provider .. "/" .. resolved.model)
  return resolved
end
runs({}, "mock-plugin", "mock-model")
runs({ settings = { provider = "chatgpt" } }, "chatgpt", defaults.models.chatgpt)
assert(runs({ settings = { reasoning_effort = "none" } }, "mock-plugin", "mock-model").reasoning_effort == "none")
runs({ own = 'return { provider = "chatgpt", model = "gpt-5.5" }' }, "chatgpt", "gpt-5.5")
runs({ variables = { NEFOR_DEFAULT_MODEL = "variable" } }, "mock-plugin", "variable")
runs({ variables = { NEFOR_DEFAULT_MODEL = "variable" }, own = 'return { model = "own" }' }, "mock-plugin", "own")
runs({ own = 'return { model = "own" }', launch = { provider = "chatgpt", model = "asked" } }, "chatgpt", "asked")

-- Only the effort can be left out.
local function without(name)
  local rest = with {}
  rest[name] = nil
  return settings.resolve(rest, catalog, {})
end
assert(assert(without("reasoning_effort")).reasoning_effort == nil)
local _, missing = without("limits")
assert(missing and missing.message == "config/settings.lua: `limits` is missing")

-- Another place can change one limit alone.
local limits = runs({ own = "return { limits = { result_bytes = 5 } }" }, "mock-plugin", "mock-model").limits
assert(limits.result_bytes == 5 and limits.round_bytes == defaults.limits.round_bytes)

-- An extra provider's account is shown like the others.
local extra = runs({ own = [[return { extra_providers = {
  { name = "lab", kind = "openai", base_url = "x", reports_cost = true } } }]] }, "mock-plugin", "mock-model")
assert(table.concat(providers.usage_ids(catalog, extra), " ")
  == "chatgpt/subscription openrouter/session-total lab/session-total")
os.remove(own_file)
