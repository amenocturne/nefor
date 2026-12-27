-- A program compiled by MAG: the request for one, and what an agent or a person
-- should know of it before it runs, which is the kinds of its nodes and their tree.
--
-- What runs later is the program itself and not what is read here. So one with
-- anything in it that this file doesn't know is refused: it could hide a node from
-- the check of permissions.

local graph_protocol = require("nefor.graph_protocol")
local dense = require("nefor.json_copy").dense

local M = {}

-- `opts`, the same for every program of a config:
--
--   module_roots   where imports are looked up, in order
--   inputs         what a program can ask of the config with `host_input`, by name
--   project_build  { cache_dir, no_cache }: MAG keeps the programs it compiled
function M.compile_request(id, folder, entry, opts)
  local build, inputs = opts.project_build, opts.inputs or {}
  if not build then
    return graph_protocol.load { id = id, entry = entry, module_roots = opts.module_roots, inputs = inputs,
      source_dir = folder }
  end
  return graph_protocol.build { id = id, entry = entry, module_roots = opts.module_roots, inputs = inputs,
    project_root = folder, cache_dir = build.cache_dir, no_cache = build.no_cache or false }
end

-- === Reading one ===

local ENVELOPE = { "format", "version", "program" }
local PROGRAM = { "actors", "routes", "messages", "operations", "nodes", "result" }
local WORKER = { "id", "on", "collect", "actors", "routes", "inputs", "nodes" }
local PACKED = { "$mag", "value" }

local function fields_problem(value, fields, place)
  if type(value) ~= "table" then return place .. " must be an object" end
  local known = {}
  for _, field in ipairs(fields) do
    known[field] = true
    if value[field] == nil then return place .. " requires " .. field end
  end
  for field in pairs(value) do
    if not known[field] then return place .. " has unknown field " .. tostring(field) end
  end
end

local function read_node(actor)
  local packed = actor.params
  if fields_problem(packed, PACKED, "") or packed["$mag"] ~= "packed-value" then
    return nil, "params must be a compiler-owned packed value"
  end
  return { id = actor.id, factory = actor.factory, params = packed.value, outputs = actor.outputs }
end

local function add_nodes(nodes, actors, location, traversal)
  -- `ipairs` stops at a gap in a list, and what comes after it would go unseen.
  if not dense(actors) then return location .. " must be a list" end
  local seen = {}
  for i, actor in ipairs(actors) do
    local place = ("%s[%d]"):format(location, i)
    local id = type(actor) == "table" and actor.id
    if type(id) ~= "string" or id == "" or seen[id] then return place .. " lacks a unique id" end
    seen[id] = true
    local node, problem = read_node(actor)
    if not node then return place .. "." .. problem end
    if traversal then
      node.label = id .. " (each item of " .. traversal .. ")"
      node.id = nil
    end
    nodes[#nodes + 1] = node
  end
end

local function read_workers(nodes, operations)
  if not dense(operations) then return nil, "program.operations must be a list" end
  local workers = {}
  for i, worker in ipairs(operations) do
    local place = ("program.operations[%d]"):format(i)
    local problem = fields_problem(worker, WORKER, place)
    if problem then return nil, problem end
    if type(worker.id) ~= "string" or worker.id == "" then return nil, place .. " lacks an id" end
    problem = add_nodes(nodes, worker.actors, place .. ".actors", worker.id)
    if problem then return nil, problem end
    local endpoint = type(worker.on) == "table" and worker.on.endpoint
    local value = type(endpoint) == "table" and endpoint.value
    local trigger = type(value) == "table" and value.id
    if type(trigger) ~= "string" or workers[trigger] then return nil, place .. " lacks a unique trigger" end
    if not dense(worker.nodes) then return nil, place .. ".nodes must be a list" end
    workers[trigger] = worker.nodes
  end
  return workers
end

-- What `artifact` would run, or nil and what is wrong with it:
--
--   tree   the nodes as the author named them, each { path, members }
--   nodes  every actor to judge. A worker's actors have a label in place of
--          an id until the workflow gives them one for each item.
--   workers  the steps behind each traversal, by the actor that takes the items
function M.read(artifact)
  if type(artifact) ~= "table" or artifact.format ~= "nefor.mag" or artifact.version ~= 6 then
    return nil, "artifact must be a nefor.mag version 6 envelope"
  end
  local program = artifact.program
  local problem = fields_problem(artifact, ENVELOPE, "program envelope") or fields_problem(program, PROGRAM, "program")
  if problem then return nil, problem end
  local nodes = {}
  problem = add_nodes(nodes, program.actors, "program.actors")
  if problem then return nil, problem end
  local workers
  workers, problem = read_workers(nodes, program.operations)
  if not workers then return nil, problem end
  return { tree = program.nodes, nodes = nodes, workers = workers }
end

-- Each worker appears once. Its copies only have names after the list arrives.
function M.tree_text(program)
  local lines, seen = {}, {}
  local function show(path, place, indent)
    for depth, name in ipairs(path) do
      place = place .. "\0" .. name
      if not seen[place] then
        seen[place] = true
        lines[#lines + 1] = ("  "):rep(indent + depth - 1) .. "- " .. name
      end
    end
    return place
  end
  for _, node in ipairs(program.tree) do
    local place = show(node.path, "", 0)
    for _, actor in ipairs(node.members) do
      local worker = program.workers[actor]
      if worker then
        local parent = show({ "[each item]" }, place, #node.path)
        for _, step in ipairs(worker) do show(step.path, parent, #node.path + 1) end
      end
    end
  end
  return #lines > 0 and table.concat(lines, "\n") or "(empty workflow)"
end

return M
