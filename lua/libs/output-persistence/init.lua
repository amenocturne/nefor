-- Disposable MAG artifacts: one create-only file per output arrival.

local json = nefor.json

local M = {}

local sh_quote = require("nefor.shell").quote

local function safe_segment(value, fallback)
  local s = tostring(value or "")
  s = s:gsub("[^%w%._%-]+", "-"):gsub("^-+", ""):gsub("-+$", "")
  if s == "" then return fallback end
  return s
end

local function mkdir_p(path)
  if nefor and nefor.fs and type(nefor.fs.mkdir_p) == "function" then
    local ok, result = pcall(nefor.fs.mkdir_p, path)
    if ok and type(result) == "table" and result.ok == true then return true end
  end
  local ok = os.execute("mkdir -p " .. sh_quote(path) .. " >/dev/null 2>&1")
  return ok == true or ok == 0
end

local function output_text(output)
  if type(output) == "table" and type(output.text) == "string" then return output.text end
  if type(output) == "string" then return output end
  local ok, encoded = pcall(json.encode, output)
  if ok and type(encoded) == "string" then return encoded end
  return tostring(output)
end

-- Capture before routing can change the value or attach artifact metadata.
-- The captured bytes and arrival paths are independent of later mutations.
function M.capture(root, body, output, arrival_ordinal)
  if type(body) ~= "table" or type(output) ~= "table" then return nil end
  local run_id = body.run_id
  local node_id = body.node_id
  if type(run_id) ~= "string" or run_id == "" then return nil end
  if type(node_id) ~= "string" or node_id == "" then return nil end

  local session_id = body.session_id
  if type(root) ~= "string" or root == ""
      or type(session_id) ~= "string" or session_id == "" then return nil end

  local run_segment = safe_segment(body.run_name or run_id, safe_segment(run_id, "run"))
  local node_segment = "@arrival-" .. tostring(arrival_ordinal)
  local relpath = "runs/" .. run_segment .. "/" .. node_segment .. ".output"
  local dir = root .. "/" .. session_id .. "/mag/runs/" .. run_segment
  local path = root .. "/" .. session_id .. "/mag/" .. relpath

  return { dir = dir, path = path, relpath = relpath, bytes = output_text(output) }
end

function M.persist_captured(captured, atomic)
  if not captured or not mkdir_p(captured.dir) then return nil, "directory_failed" end
  local writer = atomic and nefor.fs.write_arrival_file_new or (not atomic and nefor.fs.write_file_new)
  if not writer then return nil, "unavailable" end
  local write = writer(captured.path, captured.bytes)
  if not write.ok then return nil, write.code or "write_failed" end

  return { output_path = captured.path, output_relpath = captured.relpath }
end

function M.persist(root, body, output, arrival_ordinal)
  return M.persist_captured(M.capture(root, body, output, arrival_ordinal))
end

-- Unlike an arrival artifact this is one slot, not a graph value. Keep strings
-- byte-for-byte and encode structured tool output whole (including `text`).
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
