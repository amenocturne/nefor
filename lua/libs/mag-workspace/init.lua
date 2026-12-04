-- lua/libs/mag-workspace/init.lua — MAG workspace management and preview formatting.
--
-- Provides two things:
--   1. Workspace layout: one writable MAG source directory per calling node,
--      under the session's MAG folder, created by its first write.
--   2. Preview formatting: render a graph modification (the shape the
--      mag plugin replies with on `mag.loaded`) into a human-readable
--      string the lead can inspect before executing.
--
-- Compilation itself lives in the mag plugin: the lead emits `mag.load`
-- and reads the modification off the `mag.loaded` reply
-- (examples/nefor-agent/lead-workflow/init.lua). The `mag` CLI binary remains a dev
-- tool for humans; nothing here shells out to it.

local graph_protocol = require("nefor.graph_protocol")

local M = {}

-- Explicit per-consumer opt-in; the composition owns storage selection.
function M.project_build_options(options)
  if options == nil or options == false then return nil end
  local function invalid(message)
    return nil, { code = "invalid_project_build", message = message }
  end
  if type(options) ~= "table" then return invalid("project_build must be a table or false") end
  if type(options.cache_dir) ~= "string" or options.cache_dir:sub(1, 1) ~= "/" then
    return invalid("project_build.cache_dir must be an absolute path")
  end
  if options.no_cache ~= nil and type(options.no_cache) ~= "boolean" then
    return invalid("project_build.no_cache must be a boolean")
  end
  return { cache_dir = options.cache_dir, no_cache = options.no_cache or false }
end

function M.compile_request(id, project_root, entry, module_roots, project_build)
  if project_build then
    return graph_protocol.build {
      id = id, entry = entry, module_roots = module_roots,
      project_root = project_root, cache_dir = project_build.cache_dir,
      no_cache = project_build.no_cache,
    }
  end
  return graph_protocol.load {
    id = id, entry = entry, module_roots = module_roots, source_dir = project_root,
  }
end

local sh_quote = require("nefor.shell").quote

local function mkdir_p(path)
  if nefor and nefor.fs and type(nefor.fs.mkdir_p) == "function" then
    local ok = pcall(nefor.fs.mkdir_p, path)
    if ok then return true end
  end
  local ok = os.execute("mkdir -p " .. sh_quote(path) .. " >/dev/null 2>&1")
  return ok == true or ok == 0
end

local function exists(path)
  if nefor and nefor.fs and type(nefor.fs.exists) == "function" then
    return nefor.fs.exists(path)
  end
  local handle = io.open(path, "r")
  if handle then handle:close(); return true end
  return false
end

local function is_symlink(path)
  if nefor and nefor.fs and type(nefor.fs.is_symlink) == "function" then
    return nefor.fs.is_symlink(path) == true
  end
  local result = os.execute("test -L " .. sh_quote(path) .. " >/dev/null 2>&1")
  return result == true or result == 0
end

-- The directories between a session's MAG folder and a workspace are created
-- by this library from run and node names. One of them being a symlink would
-- move the whole workspace, so they are checked like the workspace itself.
local function workspace_symlink(root, workspace)
  local session, rest
  if type(root) == "string" and workspace:sub(1, #root + 1) == root .. "/" then
    session, rest = workspace:sub(#root + 2):match("^([^/]+)/(.+)$")
  end
  if not session then return is_symlink(workspace) end
  local current = root .. "/" .. session
  for part in rest:gmatch("[^/]+") do
    current = current .. "/" .. part
    if is_symlink(current) then return true end
  end
  return false
end

-- The JSON Schema pattern of a MAG source path: any folders, then a file name
-- with at least one character before `.mag` or `.magl`. It is anchored at
-- both ends, so it means the same to a reader that searches for a match and
-- to one that requires the whole value to match (as the grammar-constrained
-- decoders of some model hosts do).
M.SOURCE_PATH_PATTERN = "^(.*/)?[^/]+\\.(mag|magl)$"

-- nil when `file` names a MAG source file, otherwise what is wrong with it,
-- worded to follow ``argument `file` ``. The same rule as SOURCE_PATH_PATTERN,
-- in words and with the value received.
function M.source_name_problem(file)
  if type(file) ~= "string" then return nil end
  local name = file:match("[^/]*$")
  local stem, extension = name:match("^(.*)%.([^.]*)$")
  if extension ~= "mag" and extension ~= "magl" then
    return "must name a MAG source file ending in `.mag` or `.magl`, like `inspect.mag`; got `"
      .. file .. "`"
  end
  if stem == "" then
    return "must name a file, like `inspect.mag`; got `" .. file
      .. "`, which has no name before the extension"
  end
  return nil
end

-- Resolve a model-authored source name inside one workspace. Rejecting
-- symlink components is what makes lexical containment meaningful even when a
-- prior process has written into the workspace.
local function resolve_file(root, workspace, file)
  if type(workspace) ~= "string" or workspace:sub(1, 1) ~= "/" then
    return nil, "workspace must be an absolute path"
  end
  if type(file) ~= "string" or file == "" then return nil, "file must be non-empty" end
  if file:sub(1, 1) == "/" then return nil, "absolute paths are not allowed: " .. file end
  local parts = {}
  for part in file:gmatch("[^/]+") do
    if part == "." or part == ".." then
      return nil, "path traversal is not allowed: " .. file
    end
    if part:find("%z") then return nil, "file contains a NUL byte" end
    parts[#parts + 1] = part
  end
  if #parts == 0 or table.concat(parts, "/") ~= file then
    return nil, "file must be a normalized relative path: " .. file
  end
  if workspace_symlink(root, workspace) then return nil, "workspace is a symlink" end
  local current = workspace
  for _, part in ipairs(parts) do
    current = current .. "/" .. part
    if is_symlink(current) then return nil, "symlink paths are not allowed: " .. file end
  end
  return current
end

local function ensure_parent(path)
  local parent = path:match("(.+)/[^/]+$")
  if parent and not mkdir_p(parent) then return nil, "cannot create parent directory" end
  return true
end

local function read_text(path)
  local handle, err = io.open(path, "rb")
  if not handle then return nil, err end
  local value = handle:read("*a")
  handle:close()
  if value:find("%z") then return nil, "file contains binary data" end
  return value
end

local function write_text(path, content)
  local ok, err = ensure_parent(path)
  if not ok then return nil, err end
  local handle, open_error = io.open(path, "w")
  if not handle then return nil, open_error end
  local wrote, write_error = handle:write(content)
  local closed, close_error = handle:close()
  if not wrote or not closed then
    os.remove(path)
    return nil, write_error or close_error
  end
  return true
end

-- Make a workspace a compilable MAG project: the directory and a minimal
-- manifest. Canonical and config-owned module roots stay where the
-- package/config materialized them and are supplied to the compiler
-- explicitly; copying them here would create stale session state.
local function ensure_project(root, ws)
  if type(ws) ~= "string" or ws:sub(1, 1) ~= "/" then
    return nil, "workspace must be an absolute path"
  end
  if workspace_symlink(root, ws) then return nil, "workspace is a symlink" end
  if not mkdir_p(ws) then
    return nil, "failed to create workspace: " .. ws
  end

  -- noclobber also protects an authored manifest created concurrently. Existing
  -- content (even invalid TOML) belongs to the author, not initialization.
  local manifest = ws .. "/mag.toml"
  local fs = nefor and nefor.fs
  local ok
  if fs and type(fs.exists) == "function" and type(fs.create_file) == "function" then
    ok = fs.exists(manifest) or fs.create_file(manifest, "version = 1\n").ok
  else
    local quoted = sh_quote(manifest)
    local status = os.execute("test -e " .. quoted
      .. " || (set -C; printf 'version = 1\\n' > " .. quoted .. ")")
    ok = status == true or status == 0
  end
  if not ok then
    return nil, "failed to initialize project manifest: " .. manifest
  end
  return ws, nil
end

local function write_file(root, workspace, file, new_string, old_string)
  local path, path_error = resolve_file(root, workspace, file)
  if not path then return nil, path_error end
  if type(new_string) ~= "string" then return nil, "new_string must be a string" end
  if old_string == nil then
    local existed = exists(path)
    local project, project_error = ensure_project(root, workspace)
    if not project then return nil, project_error end
    local ok, error = write_text(path, new_string)
    if not ok then return nil, error end
    return { operation = existed and "overwritten" or "created", source_path = path }
  end
  if type(old_string) ~= "string" or old_string == "" then
    return nil, "old_string must be a non-empty string when present"
  end
  if old_string == new_string then return nil, "old_string and new_string must differ" end
  local content, read_error = read_text(path)
  if not content then return nil, read_error end
  local count, search_at = 0, 1
  while true do
    local start_at, end_at = content:find(old_string, search_at, true)
    if not start_at then break end
    count = count + 1
    search_at = end_at + 1
  end
  if count == 0 then return nil, "old_string was not found in the file" end
  if count > 1 then return nil, "old_string matched multiple locations; provide more context" end
  local start_at, end_at = content:find(old_string, 1, true)
  local replacement = content:sub(1, start_at - 1) .. new_string .. content:sub(end_at + 1)
  local ok, error = write_text(path, replacement)
  if not ok then return nil, error end
  return { operation = "edited", source_path = path }
end

local function require_file(root, workspace, file)
  local path, path_error = resolve_file(root, workspace, file)
  if not path then return nil, path_error end
  if not exists(path) then return nil, "source unavailable: " .. file end
  return path
end

-- Render the authored logical node hierarchy. The compiler owns these paths;
-- actor ids and lowered routes are intentionally absent from the model view.
function M.workflow_tree(descriptors)
  if type(descriptors) ~= "table" or #descriptors == 0 then return "(empty workflow)" end
  local lines, seen = {}, {}
  local function key(path, length)
    local parts = {}
    for index = 1, length or #path do parts[#parts + 1] = tostring(path[index]) end
    return table.concat(parts, "\0")
  end
  for _, descriptor in ipairs(descriptors) do
    local path = type(descriptor) == "table" and descriptor.path or nil
    if type(path) == "table" and #path > 0 then
      for length = 1, #path do
        local path_key = key(path, length)
        if not seen[path_key] then
          seen[path_key] = true
          lines[#lines + 1] = string.rep("  ", length - 1) .. "- " .. tostring(path[length])
        end
      end
    end
  end
  return #lines > 0 and table.concat(lines, "\n") or "(empty workflow)"
end

-- The session's MAG folder. Nothing is authored here directly.
--
--   <sessions root>/<session id>/mag/
--     lead/                             the lead (exception, see lead_workspace)
--     runs/<key>/<node>/.../<node>/     one workspace per calling node
--     runs/<run id>/<actor>.output      written by the runtime
local function session_dir(root, session_id)
  return root .. "/" .. session_id .. "/mag"
end

local LEAD_DIR = "lead"
local RUNS_DIR = "runs"
local OUTPUT_SUFFIX = ".output"
local MAX_SEGMENT_BYTES = 255

-- One node name as one directory name. Lowercase letters, digits, `_`, `-`
-- and a non-leading `.` stay as written; every other byte becomes `%XX`. `%`
-- is itself encoded, so two different names never share a directory,
-- including on a filesystem that folds case or normalizes Unicode. The dot of
-- a trailing `.output` is encoded too: the runtime names its output files
-- `<actor>.output` in the run folder, and a directory must never take one of
-- those names. A name too long for one directory entry is rejected, not
-- truncated.
function M.encode_segment(name)
  if type(name) ~= "string" or name == "" then
    return nil, "workspace path segment must be a non-empty string"
  end
  local encoded = name:gsub("[^a-z0-9_%.%-]", function(char)
    return string.format("%%%02X", char:byte())
  end)
  if encoded:sub(1, 1) == "." then encoded = "%2E" .. encoded:sub(2) end
  if encoded:sub(-#OUTPUT_SUFFIX) == OUTPUT_SUFFIX then
    encoded = encoded:sub(1, -#OUTPUT_SUFFIX - 1) .. "%2E" .. OUTPUT_SUFFIX:sub(2)
  end
  if #encoded > MAX_SEGMENT_BYTES then
    return nil, "workspace path segment is too long: " .. name
  end
  return encoded
end

-- The lead is the one exception to the run-and-node layout: its run id changes
-- every turn, so a workspace keyed by its run would hide the files it wrote in
-- earlier turns. It keeps one folder for the session (see the TODO at
-- `caller_workspace` in libs.lead-workflow).
local function lead_workspace(root, session_id)
  local dir = session_dir(root, session_id)
  return dir and dir .. "/" .. LEAD_DIR or nil
end

-- The folder a workspace key names. Today the key is a run id, and this is
-- that run's folder, shared with the runtime, which writes the run's outputs
-- into it under the run id as given. A key is therefore used unencoded and
-- must already be a plain folder name; any other key is rejected.
local function run_dir(root, session_id, run_id)
  local dir = session_dir(root, session_id)
  if not dir then return nil, "no data root available" end
  if type(run_id) ~= "string" or run_id == "" or M.encode_segment(run_id) ~= run_id
      or run_id:sub(1, 1) == "-" or run_id:sub(-1) == "-" then
    return nil, "run id is not usable as a folder name: " .. tostring(run_id)
  end
  return dir .. "/" .. RUNS_DIR .. "/" .. run_id
end

-- A calling node's workspace: its key's folder, then its logical node path as
-- the sidebar nests it (nefor.mag_run_projection owns that path).
local function node_workspace(root, session_id, run_id, node_path)
  local dir, run_error = run_dir(root, session_id, run_id)
  if not dir then return nil, run_error end
  if type(node_path) ~= "table" or #node_path == 0 then
    return nil, "a workspace requires a logical node path"
  end
  for _, name in ipairs(node_path) do
    local segment, segment_error = M.encode_segment(name)
    if not segment then return nil, segment_error end
    dir = dir .. "/" .. segment
  end
  return dir
end

local function initial_actor_address(id)
  id = tostring(id or "")
  return "actor:" .. tostring(#id) .. ":" .. id
end

local function template_actor_address(operation_id, slot)
  operation_id, slot = tostring(operation_id or ""), tostring(slot or "")
  return "operation:" .. tostring(#operation_id) .. ":" .. operation_id
    .. ":template:" .. tostring(#slot) .. ":" .. slot
end

local function copy(value)
  if type(value) ~= "table" then return value end
  local out = {}
  for key, child in pairs(value) do out[key] = copy(child) end
  return out
end

local function exact_fields(value, required, context)
  if type(value) ~= "table" then return nil, context .. " must be an object" end
  for key in pairs(value) do
    if not required[key] then return nil, context .. " has unknown field " .. tostring(key) end
  end
  for key in pairs(required) do
    if value[key] == nil then return nil, context .. " requires " .. key end
  end
  return true
end

local function exact_modification(value, fields, context)
  if type(value) ~= "table" then return nil, context .. " must be an object" end
  for key in pairs(value) do
    if not fields[key] then return nil, context .. " has unknown field " .. tostring(key) end
  end
  for key in pairs(fields) do
    if value[key] == nil then return nil, context .. " requires " .. key end
  end
  return copy(value)
end

local function unpack(value, context)
  local fields = 0
  if type(value) == "table" then
    for _ in pairs(value) do fields = fields + 1 end
  end
  if fields ~= 2 or value["$mag"] ~= "packed-value" or value.value == nil then
    return nil, tostring(context) .. " must be a compiler-owned packed value"
  end
  return copy(value.value)
end

local function validate_boundary(value, context)
  local ok, err = exact_fields(value,
    { type = true, type_id = true, leaves = true, through = true }, context)
  if not ok then return nil, err end
  if type(value.type_id) ~= "string" or type(value.leaves) ~= "table"
      or type(value.through) ~= "table" then
    return nil, context .. " is malformed"
  end
  for index, leaf in ipairs(value.leaves) do
    local leaf_ok, leaf_err = exact_fields(leaf, { port = true, steps = true },
      context .. ".leaves[" .. index .. "]")
    if not leaf_ok then return nil, leaf_err end
  end
  for index, flow in ipairs(value.through) do
    local flow_ok, flow_err = exact_fields(flow, { steps = true },
      context .. ".through[" .. index .. "]")
    if not flow_ok then return nil, flow_err end
  end
  return true
end

local function unpack_template_payload(payload, context)
  local ok, err = exact_fields(payload, { constructor = true, value = true }, context)
  if not ok then return nil, err end
  if payload.constructor == "Static" then
    local value, unpack_error = unpack(payload.value, context .. ".value")
    if unpack_error then return nil, unpack_error end
    return { constructor = "Static", value = value }
  end
  if payload.constructor == "Expression" then
    if type(payload.value) ~= "string" then
      return nil, context .. ".value must be an expression reference string"
    end
    return copy(payload)
  end
  return nil, context .. " has unknown TemplatePayload constructor " .. tostring(payload.constructor)
end

local function unpack_modification(modification, context, decode_content)
  decode_content = decode_content or unpack
  local materialized = copy(modification)
  for index, actor in ipairs(materialized.actors or {}) do
    local value, err = unpack(actor.params, context .. ".actors[" .. index .. "].params")
    if err then return nil, err end
    actor.params = value
  end
  for index, message in ipairs(materialized.messages or {}) do
    local value, err = decode_content(message.content, context .. ".messages[" .. index .. "].content")
    if err then return nil, err end
    message.content = value
  end
  return materialized
end

local function unpack_operations(operations)
  local materialized = copy(operations)
  for operation_index, operation in ipairs(materialized) do
    local ok, operation_error = exact_fields(operation, {
      id = true, on = true, captures = true, expressions = true, template = true,
    }, "program.operations[" .. operation_index .. "]")
    if not ok then return nil, operation_error end
    for capture_id, capture in pairs(operation.captures or {}) do
      local value, err = unpack(capture.value, "program.operations[" .. operation_index
        .. "].captures." .. tostring(capture_id) .. ".value")
      if err then return nil, err end
      capture.value = value
    end
    local template, err = unpack_modification(operation.template or {},
      "program.operations[" .. operation_index .. "].template", unpack_template_payload)
    if not template then return nil, err end
    operation.template = template
  end
  return materialized
end

function M.decode_artifact(artifact)
  if type(artifact) ~= "table" or artifact.format ~= "nefor.mag" or artifact.version ~= 4 then
    return nil, "artifact must be a nefor.mag version 4 envelope"
  end
  if artifact.kind == "program" then
    local ok, envelope_error = exact_fields(artifact,
      { format = true, version = true, kind = true, program = true }, "program envelope")
    if not ok then return nil, envelope_error end
    ok, envelope_error = exact_fields(artifact.program,
      { initial = true, operations = true }, "program payload")
    if not ok or type(artifact.program.operations) ~= "table" then
      return nil, envelope_error or "program.operations must be a list"
    end
    local initial, initial_error = exact_modification(artifact.program.initial, {
      types = true, actors = true, routes = true,
      messages = true, nodes = true, kills = true, result = true,
    }, "program.initial")
    if not initial then return nil, initial_error end
    local boundary_ok, boundary_error = validate_boundary(initial.result and initial.result.from,
      "program.initial.result.from")
    if not boundary_ok then return nil, boundary_error end
    local modification, modification_error = unpack_modification(initial, "program.initial")
    if not modification then return nil, modification_error end
    local operations, operations_error = unpack_operations(artifact.program.operations)
    if not operations then return nil, operations_error end
    return { kind = "program", modification = modification, operations = operations }
  end
  if artifact.kind == "delta" then
    local ok, envelope_error = exact_fields(artifact,
      { format = true, version = true, kind = true, delta = true }, "delta envelope")
    if not ok then return nil, envelope_error end
    local delta, delta_error = exact_modification(artifact.delta, {
      types = true, actors = true, routes = true,
      messages = true, nodes = true, kills = true,
    }, "delta")
    if not delta then return nil, delta_error end
    local modification, modification_error = unpack_modification(delta, "delta")
    if not modification then return nil, modification_error end
    return { kind = "delta", modification = modification, operations = {} }
  end
  return nil, "artifact envelope has an unsupported or malformed variant"
end

-- Fold over every node the kernel would spawn for a decoded program or
-- delta: the actors of its initial modification, then the actors of every
-- operation template (the nodes a dynamic workflow instantiates at run time).
-- `f(accumulator, node)` returns the next accumulator; the final one is
-- returned. A node is
--   { address, actor, kind = "initial" }
--   { address, actor, kind = "template", operation, operation_index, actor_index }
-- where `actor` is the lowered actor (`id` or `slot`, `factory`, `params`,
-- and for a template actor its `parameter_bindings`). This is the one walker
-- over the compiled form; inventories and approval decisions are folds.
function M.fold_nodes(decoded, initial, f)
  local accumulator = initial
  for _, actor in ipairs(decoded.modification.actors or {}) do
    accumulator = f(accumulator, {
      address = initial_actor_address(actor.id), actor = actor, kind = "initial",
    })
  end
  for operation_index, operation in ipairs(decoded.operations or {}) do
    local template = type(operation) == "table" and operation.template or nil
    for actor_index, actor in ipairs(type(template) == "table" and template.actors or {}) do
      accumulator = f(accumulator, {
        address = template_actor_address(operation.id, actor.slot), actor = actor,
        kind = "template", operation = operation, operation_index = operation_index,
        actor_index = actor_index,
      })
    end
  end
  return accumulator
end

function M.actor_inventory(decoded)
  return M.fold_nodes(decoded, {}, function(entries, node)
    entries[#entries + 1] = node
    return entries
  end)
end

M.initial_actor_address = initial_actor_address
M.template_actor_address = template_actor_address

-- Each consumer gets its own workspace operations over the supplied root.
function M.new(options)
  local root = type(options) == "table" and options.sessions_root
  if type(root) ~= "string" or root == "" then
    return nil, { code = "invalid_mag_workspace_config", message = "mag-workspace: sessions_root must be a non-empty string" }
  end
  return {
    resolve_file = function(workspace, file)
      return resolve_file(root, workspace, file)
    end,
    ensure_project = function(ws)
      return ensure_project(root, ws)
    end,
    write_file = function(workspace, file, new_string, old_string)
      return write_file(root, workspace, file, new_string, old_string)
    end,
    require_file = function(workspace, file)
      return require_file(root, workspace, file)
    end,
    session_dir = function(session_id)
      return session_dir(root, session_id)
    end,
    lead_workspace = function(session_id)
      return lead_workspace(root, session_id)
    end,
    run_dir = function(session_id, run_id)
      return run_dir(root, session_id, run_id)
    end,
    node_workspace = function(session_id, run_id, node_path)
      return node_workspace(root, session_id, run_id, node_path)
    end,
  }
end

return M
