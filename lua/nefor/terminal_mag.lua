local projection = require('nefor.mag_run_projection')
local M = { limit = 64, actor_limit = 256 }
local node_limit, child_limit, depth_limit, string_limit = 64, 32, 8, 256
-- A full receipt has at most 64 * 8 KiB of label bytes. Even with six-byte
-- escapes, bounded keys, paths, statuses and run headers fit the 16 MiB frame.
local path_bytes_limit = 8 * 1024
local node_status = { done = true, failed = true, killed = true }
local terminal_status = { completed = 'success', failed = 'failed', killed = 'killed' }
local display_status = { success = true, failed = true, killed = true }

function M.text(value)
  return type(value) == 'string' and #value > 0 and #value <= string_limit
    and utf8.len(value) ~= nil and not value:find('%c')
end

function M.valid_handle(id)
  return M.text(id) and id:match('^mag%-run%-%w[%w_-]*$') ~= nil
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

local function valid_paths(nodes)
  local paths, children, bytes = {}, {}, 0
  for _, node in ipairs(nodes) do
    local path = node.path
    if not array(path, depth_limit) or #path == 0 then return false end
    for _, label in ipairs(path) do
      if not M.text(label) then return false end
      bytes = bytes + #label
    end
    if bytes > path_bytes_limit then return false end
    local key = projection.path_key(path)
    if paths[key] then return false end
    paths[key] = true
    local parent = projection.path_key(path, #path - 1)
    children[parent] = (children[parent] or 0) + 1
    if children[parent] > child_limit then return false end
  end
  for parent in pairs(children) do
    if parent ~= '' and not paths[parent] then return false end
  end
  return children
end

local declaration_fields = { path = true, members = true }
-- Validate a declaration atomically, including paths and assignments already
-- declared by earlier modifications. Never keep half of a logical tree.
function M.declare(existing, declared, spawned)
  if not array(declared, node_limit - #existing) or #declared == 0 then return nil end
  local nodes, members = {}, {}
  local count = 0
  for _, node in ipairs(existing) do
    nodes[#nodes + 1] = node
    for _, member in ipairs(node.members) do members[member], count = true, count + 1 end
  end
  for _, node in ipairs(declared) do
    if not fields(node, declaration_fields) or not array(node.members, M.actor_limit - count) then return nil end
    for _, member in ipairs(node.members) do
      if not M.text(member) or members[member] or spawned[member] then return nil end
      members[member], count = true, count + 1
    end
    nodes[#nodes + 1] = node
  end
  if valid_paths(nodes) then return nodes end
end

-- Only authored paths, fixed outcomes and presentation counts cross the connector.
-- Actor IDs and membership never leave the projection.
function M.project(summaries)
  local rows = {}
  for _, summary in ipairs(summaries) do
    rows[#rows + 1] = { run_id = summary.run_id, nodes = summary.logical_nodes,
      run_name = summary.run_name, status = terminal_status[summary.terminal_status] }
  end
  return rows
end

local run_fields = { run_id = true, run_name = true, status = true, nodes = true }
local node_fields = { path = true, status = true, display_count = true }

function M.valid_rows(rows)
  if not array(rows, M.limit) or #rows == 0 then return false end
  local seen = {}
  for _, run in ipairs(rows) do
    if not fields(run, run_fields) or not M.valid_handle(run.run_id) or seen[run.run_id]
        or not M.text(run.run_name) or not display_status[run.status] or not array(run.nodes, node_limit) then return false end
    seen[run.run_id] = true
    for _, node in ipairs(run.nodes) do
      if not fields(node, node_fields) or not node_status[node.status] then return false end
    end
    local children = valid_paths(run.nodes)
    if not children then return false end
    local leaf_total = 0
    for _, node in ipairs(run.nodes) do
      local count = node.display_count
      if type(count) ~= 'number' or count % 1 ~= 0 or count < 0 or count > M.actor_limit then return false end
      local child_count = children[projection.path_key(node.path)]
      if child_count then
        if count ~= child_count then return false end
      else
        leaf_total = leaf_total + count
        if leaf_total > M.actor_limit then return false end
      end
    end
  end
  return true
end

return M
