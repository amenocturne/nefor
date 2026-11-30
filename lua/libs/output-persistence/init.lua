-- Disposable MAG artifacts: one file per arrival, plus a distinct run result
-- when the handoff cannot reuse a node occurrence's file.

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

function M.output_text(output)
  if type(output) == "table" and type(output.text) == "string" then return output.text end
  if type(output) == "string" then return output end
  local ok, encoded = pcall(json.encode, output)
  if ok and type(encoded) == "string" then return encoded end
  return tostring(output)
end

local function copy_table(t)
  local out = {}
  for k, v in pairs(t) do out[k] = v end
  return out
end

function M.persist(root, body, output, arrival_ordinal)
  if type(body) ~= "table" or type(output) ~= "table" then return nil end
  local run_id = body.run_id
  local node_id = body.node_id
  if type(run_id) ~= "string" or run_id == "" then return nil end
  if type(node_id) ~= "string" or node_id == "" then return nil end

  local session_id = body.session_id
  if type(root) ~= "string" or root == ""
      or type(session_id) ~= "string" or session_id == "" then return nil end

  local run_segment = safe_segment(body.run_name or run_id, safe_segment(run_id, "run"))
  local node_segment = arrival_ordinal and ("@arrival-" .. tostring(arrival_ordinal)) or "@result"
  local relpath = "runs/" .. run_segment .. "/" .. node_segment .. ".output"
  local dir = root .. "/" .. session_id .. "/mag/runs/" .. run_segment
  local path = root .. "/" .. session_id .. "/mag/" .. relpath

  if not mkdir_p(dir) then return nil end
  local write = nefor.fs.write_file_new(path, M.output_text(output))
  if not write.ok then return nil end

  local persisted = copy_table(output)
  persisted.output_path = path
  persisted.output_relpath = relpath
  return persisted
end

return M
