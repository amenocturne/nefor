-- The folders with the agents' MAG files. Each agent writes in one of its own and
-- reaches no other through this file:
--
--   <sessions root>/<session>/mag/
--     lead/                             the agent a person talks to
--     runs/<workflow>/<node>/…/<node>/  an agent of a workflow, by its place in
--                                       the tree that the sidebar shows
--
-- A folder appears with the first file in it. program.lua, beside this file, reads
-- what MAG compiles from one.

local fs = nefor.fs

local M = {}

-- The JSON Schema pattern of a source path: any folders, then a file name with
-- something before `.mag`. It is anchored at both ends, so it means the same to a
-- reader that searches for a match and to one that matches the whole value, as
-- some model hosts do.
M.SOURCE_PATH_PATTERN = "^(.*/)?[^/]+\\.mag$"

-- The same rule in words, to follow ``argument `file` ``; nil when `file` keeps to it.
function M.source_name_problem(file)
  local name = file:match("[^/]*$")
  local stem = name:match("^(.*)%.mag$")
  if not stem then
    return "must name a MAG source file ending in `.mag`, like `inspect.mag`; got `" .. file .. "`"
  end
  if stem == "" then
    return "must name a file, like `inspect.mag`; got `" .. file .. "`, which has no name before the extension"
  end
end

-- Why `file` doesn't name a place inside a folder, or nil.
local function path_problem(file)
  if file:sub(1, 1) == "/" then return "absolute paths are not allowed: " .. file end
  if file:find("%z") then return "file contains a NUL byte" end
  local parts = {}
  for part in file:gmatch("[^/]+") do
    if part == "." or part == ".." then return "path traversal is not allowed: " .. file end
    parts[#parts + 1] = part
  end
  if #parts == 0 or table.concat(parts, "/") ~= file then
    return "file must be a normalized relative path: " .. file
  end
end

local MAX_NAME_BYTES = 255 -- what file systems take

-- The name of a workflow or node as the name of a folder. Everything but
-- lowercase letters, digits, `_`, `-` and `.` is written as `%XX`, and so is a dot
-- at the start. So two names never share a folder, also where a file system takes
-- `A` and `a` for the same. A name that gets too long is refused: cut, it could be
-- another one's.
local function folder_name(name)
  local encoded = name:gsub("[^a-z0-9_%.%-]", function(char) return ("%%%02X"):format(char:byte()) end)
  encoded = encoded:gsub("^%.", "%%2E")
  if encoded == "" then return nil, "a node or workflow without a name has no folder" end
  if #encoded > MAX_NAME_BYTES then return nil, "workspace path segment is too long: " .. name end
  return encoded
end

local function write_text(path, text)
  local made, problem = fs.mkdir_p(path:match("(.+)/[^/]+$"))
  if not made then return "cannot create parent directory: " .. problem end
  local file
  file, problem = io.open(path, "w")
  if not file then return problem end
  local _, write_problem = file:write(text)
  local _, close_problem = file:close()
  return write_problem or close_problem
end

-- `text` with its only `old` replaced by `new`, or nil and why not.
local function replace_once(text, old, new)
  if old == "" then return nil, "old_string must be a non-empty string when present" end
  if old == new then return nil, "old_string and new_string must differ" end
  local first, last = text:find(old, 1, true)
  if not first then return nil, "old_string was not found in the file" end
  if text:find(old, last + 1, true) then
    return nil, "old_string matched multiple locations; provide more context"
  end
  return text:sub(1, first - 1) .. new .. text:sub(last + 1)
end

-- `sessions_root` is the folder with a folder for each session. All functions
-- return nil and the reason when something can't be done.
function M.new(options)
  local root = options.sessions_root
  local folders = {}

  -- With a link on the way there, a path inside an agent's folder could lead out
  -- of it. The folders above the session's own are the person's.
  local function has_link(path)
    local current = root .. "/" .. path:match("^[^/]+", #root + 2)
    for part in path:sub(#current + 2):gmatch("[^/]+") do
      current = current .. "/" .. part
      if fs.is_symlink(current) then return true end
    end
    return false
  end

  local function path_in(folder, file)
    local problem = path_problem(file)
    if problem then return nil, problem end
    local path = folder .. "/" .. file
    if has_link(path) then return nil, "symlink paths are not allowed: " .. file end
    return path
  end

  function folders.lead_workspace(session_id)
    return root .. "/" .. session_id .. "/mag/lead"
  end

  -- The folder with those of a workflow's agents.
  function folders.run_dir(session_id, run_id)
    local name, problem = folder_name(run_id)
    if not name then return nil, problem end
    return root .. "/" .. session_id .. "/mag/runs/" .. name
  end

  -- `node_path` is the names from the top of the workflow's tree to the agent.
  function folders.node_workspace(session_id, run_id, node_path)
    local folder, problem = folders.run_dir(session_id, run_id)
    if not folder then return nil, problem end
    if #node_path == 0 then return nil, "a workspace requires a logical node path" end
    for _, node in ipairs(node_path) do
      local name
      name, problem = folder_name(node)
      if not name then return nil, problem end
      folder = folder .. "/" .. name
    end
    return folder
  end

  -- Library lookup can precede the first write. Don't create a workspace for it.
  function folders.exists(folder)
    if has_link(folder) then return nil, "workspace is a symlink" end
    return fs.exists(folder)
  end

  -- Makes a folder of an agent, unless it is there.
  function folders.make(folder)
    if has_link(folder) then return nil, "workspace is a symlink" end
    local made, problem = fs.mkdir_p(folder)
    if not made then return nil, "failed to create workspace: " .. folder .. ": " .. problem end
    return folder
  end

  -- Makes a folder a MAG project, which is a folder with a manifest. One that is
  -- there is the author's, whatever is in it.
  function folders.ensure_project(folder)
    local made, problem = folders.make(folder)
    if not made then return nil, problem end
    local manifest = folder .. "/mag.toml"
    if fs.exists(manifest) then return folder end
    made, problem = fs.create_file(manifest, "version = 1\n")
    if not made then return nil, "failed to initialize project manifest: " .. manifest .. ": " .. problem end
    return folder
  end

  local function edit(path, old_string, new_string)
    local text, problem = fs.read(path)
    if not text then return nil, problem end
    text, problem = replace_once(text, old_string, new_string)
    if not text then return nil, problem end
    problem = write_text(path, text)
    if problem then return nil, problem end
    return { operation = "edited", source_path = path }
  end

  -- Writes the whole file, or with `old_string` replaces the one place that has it.
  function folders.write_file(folder, file, new_string, old_string)
    local path, problem = path_in(folder, file)
    if not path then return nil, problem end
    if old_string then return edit(path, old_string, new_string) end

    local operation = fs.exists(path) and "overwritten" or "created"
    local project
    project, problem = folders.ensure_project(folder)
    if not project then return nil, problem end
    problem = write_text(path, new_string)
    if problem then return nil, problem end
    return { operation = operation, source_path = path }
  end

  function folders.require_file(folder, file)
    local path, problem = path_in(folder, file)
    if not path then return nil, problem end
    if not fs.exists(path) then return nil, "source unavailable: " .. file end
    return path
  end

  return folders
end

return M
