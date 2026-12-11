-- Disposable MAG artifacts: one create-only file per unused tool result.

local json = nefor.json

local M = {}

-- One slot, not a graph value. Keep strings byte-for-byte and encode
-- structured tool output whole (including `text`).
-- Escape rather than sanitize: different run IDs must not name the same
-- slot file, including on case-insensitive filesystems.
local function slot_segment(id)
  return (id:gsub("[^a-z0-9_-]", function(byte) return string.format("%%%02x", byte:byte()) end))
end

function M.persist_tool_slot(root, session_id, run_id, firing_id, index, output)
  local text = output
  if text == nil then text = "" end
  if type(text) ~= "string" then
    local ok, encoded = pcall(json.encode, text)
    if not ok then return nil end
    text = encoded
  end
  local dir = root .. "/" .. session_id .. "/mag/runs/" .. slot_segment(run_id) .. "/tool-results"
  local path = dir .. "/" .. slot_segment(firing_id) .. "-" .. index .. ".txt"
  local made = nefor.fs.mkdir_p(dir)
  if not made.ok then return nil, made.error end
  local written = nefor.fs.write_file_new(path, text)
  if not written.ok then return nil, written.error end
  return path
end

return M
