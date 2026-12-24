-- A program compiled by MAG: the request for one, and what an agent or a person
-- should know of it before it runs, which is the kinds of its nodes and their tree.
--
-- What runs later is the program itself and not what is read here. So one with
-- anything in it that this file doesn't know is refused: it could hide a node from
-- the check of permissions.

local graph_protocol = require("nefor.graph_protocol")
local dense = require("nefor.json_copy").dense

local M = {}

-- `project_build`, `{ cache_dir, no_cache }`, has MAG keep the programs it compiled.
function M.compile_request(id, folder, entry, module_roots, project_build)
  if not project_build then
    return graph_protocol.load { id = id, entry = entry, module_roots = module_roots, source_dir = folder }
  end
  return graph_protocol.build { id = id, entry = entry, module_roots = module_roots, project_root = folder,
    cache_dir = project_build.cache_dir, no_cache = project_build.no_cache or false }
end

-- === Reading one ===

local ENVELOPE = { "format", "version", "kind", "program" }
local PROGRAM = { "initial", "operations" }
local INITIAL = { "types", "actors", "routes", "messages", "nodes", "kills", "result" }
local OPERATION = { "id", "on", "captures", "expressions", "template" }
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

-- `ipairs` stops at a gap in a list, and what comes after it would go unseen.
local function named_list_problem(list, key, place)
  if not dense(list) then return place .. " must be a list" end
  local seen = {}
  for i, item in ipairs(list) do
    local name = type(item) == "table" and item[key]
    if type(name) ~= "string" or name == "" or seen[name] then
      return ("%s[%d] lacks a unique %s"):format(place, i, key)
    end
    seen[name] = true
  end
end

-- The parameters of a node that are filled in while the program runs.
local function bound_parameters(bindings, place)
  if not dense(bindings) then return nil, place .. ".parameter_bindings must be a list" end
  local names = {}
  for i, binding in ipairs(bindings) do
    local path = type(binding) == "table" and binding.path
    if not dense(path) or type(path[1]) ~= "string" or path[1] == "" then
      return nil, ("%s.parameter_bindings[%d] lacks a path"):format(place, i)
    end
    names[i] = path[1]
  end
  return names
end

local function read_params(actor, place)
  local packed = actor.params
  if fields_problem(packed, PACKED, place) or packed["$mag"] ~= "packed-value" then
    return nil, place .. ".params must be a compiler-owned packed value"
  end
  return packed.value
end

local function read_node(actor, bindings, place)
  local params, params_problem = read_params(actor, place)
  if params_problem then return nil, params_problem end
  local bound, bound_problem = bound_parameters(bindings, place)
  if not bound then return nil, bound_problem end
  return { factory = actor.factory, params = params, bound = bound }
end

local function length_and(name) return #name .. ":" .. name end

local function add_initial_nodes(nodes, actors)
  local problem = named_list_problem(actors, "id", "program.initial.actors")
  if problem then return problem end
  for i, actor in ipairs(actors) do
    local node
    node, problem = read_node(actor, actor.parameter_bindings or {}, ("program.initial.actors[%d]"):format(i))
    if not node then return problem end
    node.id, node.name, node.address = actor.id, actor.id, "actor:" .. length_and(actor.id)
    nodes[#nodes + 1] = node
  end
end

local function add_template_nodes(nodes, operation, place)
  local problem = fields_problem(operation, OPERATION, place)
  if problem then return problem end
  local actors = type(operation.template) == "table" and operation.template.actors
  place = place .. ".template.actors"
  problem = named_list_problem(actors, "slot", place)
  if problem then return problem end
  for i, actor in ipairs(actors) do
    local node
    node, problem = read_node(actor, actor.parameter_bindings, ("%s[%d]"):format(place, i))
    if not node then return problem end
    node.name = actor.slot .. " (template of " .. operation.id .. ")"
    node.address = "operation:" .. length_and(operation.id) .. ":template:" .. length_and(actor.slot)
    nodes[#nodes + 1] = node
  end
end

-- What `artifact` would run, or nil and what is wrong with it:
--
--   tree   the nodes as the author named them, each { path, members }
--   nodes  every node MAG would start, first those it starts with, then those that
--          templates make while it runs. Each has:
--            name, address    how people and MAG call it
--            factory, params  its kind and parameters
--            bound            the names of parameters that are only known later
--            id               its actor's, unless a template makes it
function M.read(artifact)
  if type(artifact) ~= "table" or artifact.format ~= "nefor.mag" or artifact.version ~= 4 then
    return nil, "artifact must be a nefor.mag version 4 envelope"
  end
  if artifact.kind ~= "program" then return nil, "artifact must be a program" end
  local program = artifact.program
  local problem = fields_problem(artifact, ENVELOPE, "program envelope")
    or fields_problem(program, PROGRAM, "program payload")
    or fields_problem(program.initial, INITIAL, "program.initial")
    or named_list_problem(program.operations, "id", "program.operations")
  if problem then return nil, problem end

  local nodes = {}
  problem = add_initial_nodes(nodes, program.initial.actors)
  for i, operation in ipairs(program.operations) do
    problem = problem or add_template_nodes(nodes, operation, ("program.operations[%d]"):format(i))
  end
  if problem then return nil, problem end
  return { tree = program.initial.nodes, nodes = nodes }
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
