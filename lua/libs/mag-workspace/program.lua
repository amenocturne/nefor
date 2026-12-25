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
local PROGRAM = { "actors", "routes", "messages", "nodes", "result" }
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
  return { id = actor.id, factory = actor.factory, params = packed.value }
end

local function read_nodes(actors)
  -- `ipairs` stops at a gap in a list, and what comes after it would go unseen.
  if not dense(actors) then return nil, "program.actors must be a list" end
  local nodes, seen = {}, {}
  for i, actor in ipairs(actors) do
    local place = ("program.actors[%d]"):format(i)
    local id = type(actor) == "table" and actor.id
    if type(id) ~= "string" or id == "" or seen[id] then return nil, place .. " lacks a unique id" end
    seen[id] = true
    local node, problem = read_node(actor)
    if not node then return nil, place .. "." .. problem end
    nodes[i] = node
  end
  return nodes
end

-- What `artifact` would run, or nil and what is wrong with it:
--
--   tree   the nodes as the author named them, each { path, members }
--   nodes  every actor MAG would start, each { id, factory, params }. That is all of
--          them: a workflow that runs gets no others.
function M.read(artifact)
  if type(artifact) ~= "table" or artifact.format ~= "nefor.mag" or artifact.version ~= 5 then
    return nil, "artifact must be a nefor.mag version 5 envelope"
  end
  local program = artifact.program
  local problem = fields_problem(artifact, ENVELOPE, "program envelope") or fields_problem(program, PROGRAM, "program")
  if problem then return nil, problem end
  local nodes
  nodes, problem = read_nodes(program.actors)
  if not nodes then return nil, problem end
  return { tree = program.nodes, nodes = nodes }
end

-- The tree as text, a line for each node.
function M.tree_text(tree)
  local lines, seen = {}, {}
  for _, node in ipairs(tree) do
    local place = ""
    for depth, name in ipairs(node.path) do
      place = place .. "\0" .. name
      if not seen[place] then
        seen[place] = true
        lines[#lines + 1] = ("  "):rep(depth - 1) .. "- " .. name
      end
    end
  end
  return #lines > 0 and table.concat(lines, "\n") or "(empty workflow)"
end

return M
