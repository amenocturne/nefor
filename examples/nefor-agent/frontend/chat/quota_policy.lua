-- Whether the chat shows what accounts have used: `usage.quota = "none"` in
-- chat/init.lua takes /usage and the status line's part away. How full the
-- model's context is stays either way.

local M = {}

function M.surfaces_enabled(usage_config)
  local quota = type(usage_config) == "table" and usage_config.quota or nil
  if quota == nil then return true end
  if quota == "none" then return false end
  error("usage.quota must be `none` when set")
end

function M.filter_commands(commands, usage_config)
  if M.surfaces_enabled(usage_config) then return commands end
  local visible = {}
  for _, command in ipairs(commands or {}) do
    if command.name ~= "usage" then visible[#visible + 1] = command end
  end
  return visible
end

return M
