-- The tree of a workflow as the sidebar and the models see it: how each part of it is
-- doing, and how long it worked.
--
-- A run has
--
--   logical_nodes    what its program declares, each { path, members }: the names from the
--                    root to the node, and the ids of the actors that are the node itself
--   nodes            the actors by id. Each has a `status`, and when it worked
--                    (`started_at_ms`, `activation_started_at_ms`, `settled_at_ms`)
--   status, completed_at_ms    how it ended and when
--   group_activity   what `advance_group_activity` returned last
--
-- One of an earlier engine has only `terminal_logical_nodes`, from `terminal_outcomes`.

local M = {}

local WORKING = { running = true, working = true }

-- Of the first `length` names, or of all. Two paths never have the same key.
function M.path_key(path, length)
  local parts = {}
  for i = 1, length or #path do parts[i] = #path[i] .. ":" .. path[i] end
  return table.concat(parts, "/")
end
local path_key = M.path_key

-- A run that declares nothing shows each actor as a node, in the order they were spawned.
local function one_node_each(actors)
  local ids = {}
  for id in pairs(actors) do ids[#ids + 1] = id end
  table.sort(ids, function(a, b)
    local a_seq, b_seq = actors[a].seq or math.huge, actors[b].seq or math.huge
    if a_seq ~= b_seq then return a_seq < b_seq end
    return a < b
  end)
  local declared = {}
  for i, id in ipairs(ids) do declared[i] = { path = { id }, members = { id } } end
  return declared
end

local function declared_by(run, actors)
  if run.logical_nodes and #run.logical_nodes > 0 then return run.logical_nodes end
  return one_node_each(actors)
end

-- A run declares nodes when it starts and again whenever a template makes some. Of a path
-- that is declared twice, the first counts.
function M.merge_declared(existing, declared)
  local nodes, seen = {}, {}
  for _, list in ipairs { existing or {}, declared or {} } do
    for _, node in ipairs(list) do
      local key = path_key(node.path)
      if not seen[key] then nodes[#nodes + 1], seen[key] = node, true end
    end
  end
  return nodes
end

-- The path of the node that an actor is a part of: the one around the actor's own, unless
-- that is at the top. Nil for an actor that the run doesn't know.
function M.enclosing_path(run, actor_id)
  for _, node in ipairs(declared_by(run, run.nodes)) do
    for _, member in ipairs(node.members) do
      if member == actor_id then return table.move(node.path, 1, math.max(1, #node.path - 1), 1, {}) end
    end
  end
end

-- === How long each part worked ===

-- The keys of the nodes with an actor at work, in them or below.
function M.active_groups(run, actors)
  local active = {}
  for _, node in ipairs(declared_by(run, actors)) do
    for _, id in ipairs(node.members) do
      if actors[id] and WORKING[actors[id].status] then
        for length = 1, #node.path do active[path_key(node.path, length)] = true end
      end
    end
  end
  return active
end

-- By the key of each node { active_ms, active_since_ms }, after the actors became `actors`.
function M.advance_group_activity(run, actors, now_ms)
  local active, activity = M.active_groups(run, actors), {}
  for key, before in pairs(run.group_activity or {}) do
    activity[key] = before
    if before.active_since_ms and not active[key] then
      activity[key] = { active_ms = before.active_ms + now_ms - before.active_since_ms }
    end
  end
  for key in pairs(active) do
    local before = activity[key] or { active_ms = 0 }
    if not before.active_since_ms then
      activity[key] = { active_ms = before.active_ms, active_since_ms = now_ms }
    end
  end
  return activity
end

-- === The tree ===

-- mag-status calls it `started_at`.
local function started_at(actor) return actor.started_at_ms or actor.started_at end

-- A node without actors of its own that ran.
local function status_of_empty(run)
  if run.completed_at_ms == nil then return "pending" end
  if run.status == "failed" or run.status == "killed" then return run.status end
  return "done"
end

local function status_of_actors(members, run)
  if #members == 0 then return status_of_empty(run) end
  local is = {}
  for _, member in ipairs(members) do
    local status = member.node.status
    if WORKING[status] then status = "running"
    elseif status == "error" then status = "failed"
    elseif status == "idle" and started_at(member.node) then status = "done"
    elseif status == "killed" and not started_at(member.node) then status = "unused" end
    is[status] = true
  end
  for _, status in ipairs { "running", "failed", "killed", "done" } do
    if is[status] then return status end
  end
  -- Retiring a tool an agent never called doesn't interrupt the agent.
  return is.unused and "killed" or "pending"
end

local function status_of_children(children)
  local is = {}
  for _, child in ipairs(children) do is[child.status] = true end
  for _, status in ipairs { "running", "pending", "failed", "killed" } do
    if is[status] then return status end
  end
  return "done"
end

-- What a node says of the actors and nodes in it.
local function sum_up(node, run)
  local actors = run.nodes
  local only_holds_others = #node.children > 0 and #(node.declared.members or {}) == 0
  for _, id in ipairs(node.declared.members or {}) do
    local actor = actors[id]
    if actor then node.members[#node.members + 1] = { id = id, node = actor } end
    if actor and actor.counts then
      node.counts = node.counts or {}
      for label, n in pairs(actor.counts) do node.counts[label] = (node.counts[label] or 0) + n end
    end
  end
  node.counts = node.declared.counts or node.counts
  node.has_counts = node.counts ~= nil
  for _, child in ipairs(node.children) do
    sum_up(child, run)
    node.has_counts = node.has_counts or child.has_counts
    table.move(child.members, 1, #child.members, #node.members + 1, node.members)
  end
  local activity = (run.group_activity or {})[node.key] or {}
  node.active_ms, node.active_since_ms = activity.active_ms or 0, activity.active_since_ms
  -- One with actors of its own, such as an agent, has parts that may never be needed.
  if node.declared.status then
    -- Saved outcomes no longer have members to distinguish an agent from a group.
    node.status = node.declared.status
  elseif only_holds_others then
    node.status = status_of_children(node.children)
  else
    node.status = status_of_actors(node.members, run)
  end
  node.display_count = #node.children > 0 and #node.children or #node.members
  node.display_count = node.declared.display_count or node.display_count
  node.declared = nil
end

-- The nodes at the top. Each has its `name`, `path`, `key`, `children`, `status`, the
-- `members` { id, node } in it and below, and as `display_count` how many children or, if
-- none, actors it has.
function M.build_nodes(run)
  local nodes, by_key, top = {}, {}, {}
  for i, declared in ipairs(run.terminal_logical_nodes or declared_by(run, run.nodes)) do
    local path = declared.path
    nodes[i] = { name = path[#path], path = path, key = path_key(path), declared = declared,
      children = {}, members = {} }
    by_key[nodes[i].key] = nodes[i]
  end
  for _, node in ipairs(nodes) do
    local siblings = #node.path == 1 and top or by_key[path_key(node.path, #node.path - 1)].children
    siblings[#siblings + 1] = node
  end
  for _, node in ipairs(top) do sum_up(node, run) end
  return top
end

-- What is saved of a tree for later, without the actors.
function M.terminal_outcomes(logical_nodes, actors, status)
  local outcomes = {}
  local function append(nodes)
    for _, node in ipairs(nodes) do
      outcomes[#outcomes + 1] = { path = node.path, status = node.status, display_count = node.display_count,
        counts = node.counts }
      append(node.children)
    end
  end
  if logical_nodes and #logical_nodes > 0 then
    append(M.build_nodes { logical_nodes = logical_nodes, nodes = actors, status = status, completed_at_ms = 0 })
  end
  return outcomes
end

-- The time since an actor began or, once it is done, that it took.
local function actor_ms(actor, status, now_ms)
  local started = actor.activation_started_at_ms or started_at(actor)
  local finished = status == "running" and now_ms or actor.settled_at_ms
  return started and finished and math.max(0, finished - started)
end

local function ever_started(node)
  for _, member in ipairs(node.members) do
    if member.node.activation_started_at_ms or started_at(member.node) then return true end
  end
  return false
end

-- How long a node of `build_nodes` worked, or nil if it never did.
function M.group_elapsed_ms(node, now_ms)
  local alone = #node.children == 0 and #node.members == 1
  if alone and node.status == "running" then return actor_ms(node.members[1].node, "running", now_ms) end
  if alone and node.status == "done" then
    local took = actor_ms(node.members[1].node, "done", now_ms)
    if took then return took end
  end
  if node.status == "running" then
    return node.active_ms + math.max(0, now_ms - (node.active_since_ms or now_ms))
  end
  if node.status ~= "pending" and ever_started(node) then return node.active_ms end
end

local GLYPH = { pending = "○", running = "●", done = "✓", failed = "✗", killed = "⊗" }

local function counted(counts)
  if not counts then return "" end
  local parts = {}
  for label, n in pairs(counts) do
    if label ~= "firings" then parts[#parts + 1] = label .. " ×" .. n end
  end
  table.sort(parts)
  return (counts.firings and " ×" .. counts.firings or "")
    .. (#parts > 0 and " · " .. table.concat(parts, ", ") or "")
end

-- Show the steps that did work and where a failed run stopped.
function M.format_tree(run)
  local lines, stopped_in = {}, run.active_at_terminal or {}
  local function append(node, depth)
    -- One actor may fire several times. Its first and last timestamps include
    -- the time it waited for the other steps between attempts.
    local elapsed = ever_started(node) and node.active_ms or nil
    lines[#lines + 1] = ("  "):rep(depth) .. GLYPH[node.status] .. " " .. node.name
      .. counted(node.counts)
      .. (elapsed and (" (%.1fs active)"):format(elapsed / 1000) or "")
    for _, child in ipairs(node.children) do
      if child.has_counts or child.status == "failed" or stopped_in[child.key] then append(child, depth + 1) end
    end
  end
  for _, node in ipairs(M.build_nodes(run)) do append(node, 0) end
  return #lines > 0 and table.concat(lines, "\n") or "(empty workflow)"
end

return M
