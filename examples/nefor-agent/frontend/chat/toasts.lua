-- The notices over the screen that go away by themselves, in `state.toasts`:
-- { id, text, level = "info" or "warn", started_at_ms, ttl_ms, turn_id }.

local common = require("frontend.chat.common")
local clock = require("frontend.chat.clock")
local shallow_merge = common.shallow_merge

local M = {}

-- Forget the toasts whose `field` holds this value.
function M.drop(state, field, value)
  if value == nil then return state end
  local kept = {}
  for _, toast in ipairs(state.toasts) do
    if toast[field] ~= value then kept[#kept + 1] = toast end
  end
  return shallow_merge(state, { toasts = kept })
end

-- A toast replaces the one shown under the same id. One that belongs to a turn
-- ends with it.
function M.add(state, toast)
  state = M.drop(state, "id", toast.id)
  local toasts = {}
  for _, shown in ipairs(state.toasts) do toasts[#toasts + 1] = shown end
  toasts[#toasts + 1] = shallow_merge(toast, { started_at_ms = clock.now_ms() })
  return shallow_merge(state, { toasts = toasts })
end

return M
