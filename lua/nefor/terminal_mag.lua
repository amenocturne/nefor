-- Shared retention for the owner and the private display projection.
local M = { limit = 64 }
-- Even with six-byte JSON escapes, one maximum batch fits the 16 MiB channel.
local node_limit, string_limit = 64, 256
local node_status = { done = true, error = true, killed = true }
local terminal_status = { completed = 'success', failed = 'failed', killed = 'killed' }
local display_status = { success = true, failed = true, killed = true }

local function text(value)
  return type(value) == 'string' and #value > 0 and #value <= string_limit
    and not value:find('%c')
end

function M.valid_handle(id)
  return text(id) and id:match('^mag%-run%-%w[%w_-]*$') ~= nil
end

-- Only these fields may cross the private channel. In particular the owner
-- summary's terminal boundary is not part of the display contract.
function M.project(summaries)
  local rows = {}
  for _, summary in ipairs(summaries) do
    local nodes, seen = {}, {}
    for _, node in ipairs(summary.nodes) do
      if #nodes == node_limit then break end
      if text(node.id) and node_status[node.status] and not seen[node.id] then
        nodes[#nodes + 1] = { id = node.id, status = node.status }
        seen[node.id] = true
      end
    end
    rows[#rows + 1] = { run_id = summary.run_id, nodes = nodes,
      run_name = text(summary.run_name) and summary.run_name or summary.run_id,
      status = terminal_status[summary.terminal_status] }
  end
  return rows
end

local function array(value, limit)
  if type(value) ~= 'table' or #value > limit then return false end
  local count = 0
  for key in pairs(value) do
    if type(key) ~= 'number' or key % 1 ~= 0 or key < 1 or key > #value then return false end
    count = count + 1
  end
  return count == #value
end

local function fields(value, allowed)
  if type(value) ~= 'table' then return false end
  for key in pairs(value) do if not allowed[key] then return false end end
  return true
end

local run_fields = { run_id = true, run_name = true, status = true, nodes = true }
local node_fields = { id = true, status = true }

function M.valid_rows(rows)
  if not array(rows, M.limit) then return false end
  local seen = {}
  for _, run in ipairs(rows) do
    if not fields(run, run_fields) or not M.valid_handle(run.run_id) or seen[run.run_id]
        or not text(run.run_name) or not display_status[run.status] or not array(run.nodes, node_limit) then return false end
    seen[run.run_id] = true
    local ids = {}
    for _, node in ipairs(run.nodes) do
      if not fields(node, node_fields) or not text(node.id) or ids[node.id] or not node_status[node.status] then return false end
      ids[node.id] = true
    end
  end
  return true
end

return M
