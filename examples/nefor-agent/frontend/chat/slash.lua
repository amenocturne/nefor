-- The slash commands: their names and hints for the completion and the help
-- popup, and how one is recognised in a line. commands.lua runs them.

local at_path = require("frontend.chat.at_path")
local quota_policy = require("frontend.chat.quota_policy")
local raw_selector = require("frontend.chat.raw_selector")

local M = {}

local COMMANDS = {
  { name = "new",     aliases = { "clear" }, hint = "start a fresh chat (clears transcript)" },
  { name = "help",    aliases = {},          hint = "show the help popup" },
  { name = "stop",    aliases = {},          hint = "stop the active lead turn" },
  { name = "quit",    aliases = { "exit" },  hint = "exit nefor" },
  { name = "login",   aliases = {},          hint = "authenticate a provider", takes_args = true },
  { name = "logout",  aliases = {},          hint = "revoke a provider's auth", takes_args = true },
  { name = "model",   aliases = {},          hint = "open picker or use /model [<provider>] <model>", takes_args = true },
  { name = "usage",   aliases = {},          hint = "show configured provider usage" },
  { name = "effort",  aliases = { "think" }, hint = "set reasoning effort: /effort <level>", takes_args = true },
  { name = "compact", aliases = {},          hint = "compact active model context" },
  { name = "resume",  aliases = {},          hint = "open session picker or use /resume <id>", takes_args = true },
  { name = "safe",    aliases = {},          hint = "ask before unsure calls; deny denied calls" },
  { name = "auto",    aliases = {},          hint = "run only safe calls without asking" },
  { name = "yolo",    aliases = {},          hint = "run even denied calls under Default policy (DANGEROUS)" },
  { name = "raw",     aliases = {},          hint = "reveal a tool receipt: /raw <id>", takes_args = true },
}

local function commands(usage_config)
  return quota_policy.filter_commands(COMMANDS, usage_config)
end

function M.help(usage_config)
  local lines = { "Slash commands (permission modes never widen ReadOnly):" }
  for _, cmd in ipairs(commands(usage_config)) do
    local names = { "/" .. cmd.name }
    for _, alias in ipairs(cmd.aliases) do names[#names + 1] = "/" .. alias end
    lines[#lines + 1] = "  " .. table.concat(names, " / ") .. " — " .. cmd.hint
  end
  return table.concat(lines, "\n")
end

-- Split `/cmd args` into both, or return nothing when `text` isn't a command.
function M.parse(text)
  -- `/Users/a.png` starts like a command too. Pasted paths are plain text.
  if text:find("^/%S+/") then return nil end
  local name, args = text:match("^/(%S+)%s*(.*)$")
  return name, args ~= "" and args or nil
end

-- === Completion ===

-- Commands whose name or an alias starts with `typed`, the closest first.
local function matching_commands(typed, usage_config)
  local matches, place = {}, {}
  for index, cmd in ipairs(commands(usage_config)) do
    local matched = cmd.name:sub(1, #typed) == typed
    for _, alias in ipairs(cmd.aliases) do matched = matched or alias:sub(1, #typed) == typed end
    if matched then matches[#matches + 1], place[cmd] = cmd, index end
  end
  table.sort(matches, function(a, b)
    if (a.name == typed) ~= (b.name == typed) then return a.name == typed end
    if #a.name ~= #b.name then return #a.name < #b.name end
    return place[a] < place[b]
  end)
  return matches
end

-- After `/raw ` come the numbers of the tool calls. No other command completes
-- its arguments, so the list goes away.
local function matches_for(typed, state, usage_config)
  typed = typed:lower()
  local name, argument = typed:match("^(%S+)%s+(.*)$")
  if name == "raw" then return raw_selector.candidates(state.entries, argument) end
  return name and {} or matching_commands(typed, usage_config)
end

-- What the prompt completes (libs/tui/widget/prompt.lua): commands, and files after an `@`.
local function completions(usage_config, path_options)
  return {
    {
      trigger = "/",
      anchor = "start",
      matches = function(typed, state) return matches_for(typed, state, usage_config) end,
      line = function(cmd) return ("/%-16s  %s"):format(cmd.name, cmd.hint) end,
      apply = function(cmd) return "/" .. cmd.name .. (cmd.takes_args and " " or "") end,
    },
    at_path.completion(path_options),
  }
end

function M.bind(usage_config, path_options)
  local sources = completions(usage_config, path_options)
  return {
    help = function() return M.help(usage_config) end,
    completions = function() return sources end,
    parse = M.parse,
  }
end

return M
