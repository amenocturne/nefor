local function text(value) return type(value) == "string" end
local function nonempty(value) return text(value) and value ~= "" end
local function natural(value) return math.type(value) == "integer" and value >= 0 end
local function positive(value) return natural(value) and value > 0 end
local function timeout(value)
  return type(value) == "table" and (
    (value.present == true and positive(value.milliseconds)) or
    (value.present == false and value.milliseconds == 0 and natural(value.milliseconds)))
end
local function argv(value)
  if type(value) ~= "table" or not text(value[1]) then return false end
  local count = 0
  for index, arg in pairs(value) do
    if not positive(index) or index > #value or not text(arg) then return false end
    count = count + 1
  end
  return count == #value
end

local specs = {
  read_file = { peer = "basic-tools", required = { path = text },
    optional = { cwd = text, offset = natural, max_bytes = positive } },
  read_image = { peer = "basic-tools", required = { path = text }, optional = { cwd = text } },
  write_file = { peer = "basic-tools", required = { path = text, new_string = text },
    optional = { old_string = nonempty } },
  ["shell.script"] = { peer = "basic-tools", cancellable = true,
    required = { script = text, cwd = text, timeout = timeout }, optional = { stdin = text } },
  ["process.exec"] = { peer = "basic-tools", cancellable = true,
    required = { argv = argv, cwd = text, timeout = timeout }, optional = { stdin = text } },
  git_worktree_root = { peer = "git-worktree", required = { directory = nonempty } },
  git_worktree_open = { peer = "git-worktree",
    required = { repository = text, path = text, branch = text } },
  git_worktree_create = { peer = "git-worktree",
    required = { repository = text, path = text, branch = text, base = text } },
}

local M = {}

function M.validate(operation, args)
  local spec = specs[operation]
  if not spec then return nil, "Unknown action operation" end
  if type(args) ~= "table" then return nil, "Action arguments must be an object" end
  local optional = spec.optional or {}
  for key, check in pairs(spec.required) do
    if not check(args[key]) then return nil, operation .. ": invalid argument `" .. key .. "`" end
  end
  for key, value in pairs(args) do
    local check = spec.required[key] or optional[key]
    if not check or not check(value) then
      return nil, operation .. ": invalid argument `" .. tostring(key) .. "`"
    end
  end
  return spec
end

return M
