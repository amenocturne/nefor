-- The saved sessions a person can choose from, and how one is shown in a list.
local chat_protocol = require("nefor.chat_protocol")
local utf8_prefix = require("nefor.utf8_prefix")

local M = {}

-- The prompt a row of a session file holds, or nothing for any other row. The
-- last row of a session that was cut short may be incomplete.
local function prompt_in(line)
  if not line:find(chat_protocol.submitted.kind, 1, true) then return nil end
  local row = nefor.json.decode(line)
  local message = row and nefor.json.decode(row.payload)
  if message and message.body.kind == chat_protocol.submitted.kind then return message.body.text end
end

-- The sessions saved in `root`, the last used first: { id, path, started_at,
-- preview }. The preview is the first prompt. Sessions without one never got
-- past opening and are left out.
local function list_recent(root, limit)
  local files = {}
  for _, file in ipairs(nefor.fs.list_dir(root) or {}) do
    local id = not file.is_dir and file.name:match("^([%w%-]+)%.jsonl$")
    if id then files[#files + 1] = { id = id, path = root .. "/" .. file.name, modified_at = file.modified_at or 0 } end
  end
  table.sort(files, function(a, b)
    if a.modified_at == b.modified_at then return a.id < b.id end
    return a.modified_at > b.modified_at
  end)
  local found = {}
  for _, saved in ipairs(files) do
    if #found == limit then break end
    local file = io.open(saved.path, "r")
    if file then
      saved.started_at = (file:read("*l") or ""):match('"started_at"%s*:%s*"([^"]+)"') or "?"
      -- Sessions can be large, so read no further than the first prompt.
      for line in file:lines() do
        saved.preview = prompt_in(line)
        if saved.preview then break end
      end
      file:close()
      if saved.preview then found[#found + 1] = saved end
    end
  end
  return found
end

-- The sessions saved in one folder. `picker` is the popup that both
-- `nefor resume` and /resume open.
function M.new(root)
  return {
    list_recent = function(limit) return list_recent(root, limit) end,
    picker = function()
      return { variant = "session_picker", root = root, sessions = list_recent(root), cursor = 1 }
    end,
  }
end

-- `text` on one line and at most `n` bytes long, for a list.
function M.clip_preview(text, n)
  if text == nil then return "" end
  text = tostring(text):gsub("\n", " "):gsub("\r", " ")
  if #text <= n then return text end
  return utf8_prefix.take(text, math.max(0, n - 1)) .. "…"
end

-- `2026-07-10T12:30:00Z` as `07-10 12:30`. Anything else stays as it is.
function M.format_started_at(s)
  local mo, dy, hh, mm = s:match("^%d%d%d%d%-(%d%d)%-(%d%d)T(%d%d):(%d%d)")
  if mo == nil then return s end
  return string.format("%s-%s %s:%s", mo, dy, hh, mm)
end

return M
