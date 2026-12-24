-- The slash commands: their names and hints for the completion and the help popup, and how one
-- is recognised in a line. commands.lua runs them.
local raw_selector = require("frontend.chat.raw_selector")

local M = {}

local COMMANDS = {
  { name = "new", alias = "clear", hint = "start a fresh chat (clears transcript)" },
  { name = "help", hint = "show the help popup" },
  { name = "stop", hint = "stop the active lead turn" },
  { name = "quit", alias = "exit", hint = "exit nefor" },
  { name = "login", hint = "authenticate a provider", takes_args = true },
  { name = "logout", hint = "revoke a provider's auth", takes_args = true },
  { name = "model", hint = "open picker or use /model [<provider>] <model>", takes_args = true },
  { name = "usage", hint = "show configured provider usage" },
  { name = "effort", alias = "think", hint = "set reasoning effort: /effort <level>", takes_args = true },
  { name = "compact", hint = "compact active model context" },
  { name = "resume", hint = "open session picker or use /resume <id>", takes_args = true },
  { name = "safe", hint = "ask before unsure calls; deny denied calls" },
  { name = "auto", hint = "run only safe calls without asking" },
  { name = "yolo", hint = "run even denied calls under Default policy (DANGEROUS)" },
  { name = "raw", hint = "reveal a tool receipt: /raw <id>", takes_args = true },
}

-- /usage is only there when the chat shows what accounts have used.
local function offered(shows_usage)
  local list = {}
  for _, command in ipairs(COMMANDS) do
    if shows_usage or command.name ~= "usage" then list[#list + 1] = command end
  end
  return list
end

function M.help(shows_usage)
  local lines = { "Slash commands (permission modes never widen ReadOnly):" }
  for _, command in ipairs(offered(shows_usage)) do
    local names = "/" .. command.name .. (command.alias and " / /" .. command.alias or "")
    lines[#lines + 1] = "  " .. names .. " — " .. command.hint
  end
  return table.concat(lines, "\n")
end

-- `/think high` is the command "effort" with "high" after it. Nothing when `text` isn't a
-- command.
function M.parse(text)
  -- `/Users/a.png` starts like a command too. Pasted paths are plain text.
  if text:find("^/%S+/") then return nil end
  local name, args = text:match("^/(%S+)%s*(.-)%s*$")
  for _, command in ipairs(COMMANDS) do
    if name and command.alias == name then name = command.name end
  end
  return name, args ~= "" and args or nil
end

-- === Completion ===

local function starts_with(name, typed)
  return name ~= nil and name:sub(1, #typed) == typed
end

-- The commands whose name or alias starts with `typed`, the closest first.
local function matching(typed, shows_usage)
  local matches, place = {}, {}
  for index, command in ipairs(offered(shows_usage)) do
    if starts_with(command.name, typed) or starts_with(command.alias, typed) then
      matches[#matches + 1], place[command] = command, index
    end
  end
  table.sort(matches, function(a, b)
    if (a.name == typed) ~= (b.name == typed) then return a.name == typed end
    if #a.name ~= #b.name then return #a.name < #b.name end
    return place[a] < place[b]
  end)
  return matches
end

-- For the prompt (libs/tui/widget/prompt.lua).
function M.completion(shows_usage)
  return {
    trigger = "/",
    anchor = "start",
    matches = function(typed, state)
      typed = typed:lower()
      -- After `/raw ` come the numbers of the tool calls. No other command completes what
      -- follows it.
      local name, args = typed:match("^(%S+)%s+(.*)$")
      if name == "raw" then return raw_selector.candidates(state.entries, args) end
      return name and {} or matching(typed, shows_usage)
    end,
    line = function(command) return ("/%-16s  %s"):format(command.name, command.hint) end,
    apply = function(command) return "/" .. command.name .. (command.takes_args and " " or "") end,
  }
end

return M
