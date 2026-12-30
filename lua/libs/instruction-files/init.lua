-- Which instruction files (AGENTS.md, CLAUDE.md) a folder has, and what each agent knows
-- of them.
--
-- An agent hears of the files the first time it uses a folder (`remind`), and it can ask
-- (`discover`). It only gets their paths and reads them itself; what it has read is
-- remembered.
--
-- A folder has the files of its whole Git repository. Outside Git, where nothing says what
-- belongs together, it has those of the folders it is in and what is below it.
local display = require("nefor.instruction_display")
local git_root = require("libs.instruction-files.git-root")

local M = {}

local NAMES = { "AGENTS.md", "CLAUDE.md" }
local IS_INSTRUCTION_FILE = { ["AGENTS.md"] = true, ["CLAUDE.md"] = true }

local SKIPPED_FOLDERS = {
  [".git"] = true, target = true, node_modules = true, dist = true, build = true,
  [".next"] = true, [".cache"] = true, tmp = true,
}

-- === Paths ===

local function absolute(path, base)
  if path:sub(1, 1) ~= "/" then path = base .. "/" .. path end
  path = path:gsub("/+", "/"):gsub("/%./", "/"):gsub("/%.$", "/")
  return #path > 1 and path:gsub("/$", "") or path
end

local function parent(path)
  return path:match("^(.+)/[^/]*$") or "/"
end

-- A tool can be about to make a file or a folder that isn't there yet.
local function folder_of(path)
  return nefor.fs.is_dir(path) and path or parent(path)
end

local function basename(path)
  return path:match("[^/]*$")
end

-- A path in `root` without it, and any other as it is.
local function seen_from(root, path)
  local prefix = root == "/" and "/" or root .. "/"
  return path:sub(1, #prefix) == prefix and path:sub(#prefix + 1) or path
end

-- === Files ===

local function files_of(folder)
  local files = {}
  for _, name in ipairs(NAMES) do
    local path = absolute(name, folder)
    if nefor.fs.is_file(path) then files[#files + 1] = path end
  end
  return files
end

-- The instruction files of the folders that this one is in, from the top down.
local function files_above(folder)
  if folder == "/" then return {} end
  local above = parent(folder)
  local files, here = files_above(above), files_of(above)
  return table.move(here, 1, #here, #files + 1, files)
end

-- The instruction files below this folder. Links aren't followed, and a folder that can't
-- be read counts as empty.
local function files_below(root, depth)
  local files = {}
  local function search(folder, level)
    for _, entry in ipairs(nefor.fs.list_dir_physical(folder) or {}) do
      local path = absolute(entry.name, folder)
      if entry.kind == "file" and IS_INSTRUCTION_FILE[entry.name] then
        files[#files + 1] = path
      elseif entry.kind == "directory" and not SKIPPED_FOLDERS[entry.name] and (not depth or level < depth) then
        search(path, level + 1)
      end
    end
  end
  if not SKIPPED_FOLDERS[basename(root)] then search(root, 1) end
  table.sort(files)
  return files
end

-- === Arguments of tools ===

-- They come from a model, and nothing has checked them yet.
local function text_argument(args, name)
  local value = type(args) == "table" and args[name]
  if type(value) == "string" and value ~= "" then return value end
end

local function path_argument(args, spec, cwd)
  local path = text_argument(args, spec.arg or "path") or spec.default
  if not path then return end
  local own_cwd = text_argument(args, spec.cwd_arg or "cwd")
  return absolute(path, own_cwd and absolute(own_cwd, cwd) or cwd)
end

-- The folder that a call uses, by one entry of the tool's `context.folders`.
local function folder_of_call(args, spec, cwd)
  if spec.from == "cwd" then
    return absolute(text_argument(args, spec.arg or "cwd") or spec.default or ".", cwd)
  end
  local path = path_argument(args, spec, cwd)
  if not path then return end
  if spec.from == "file_path" then return parent(path) end
  if spec.from == "path_or_file" then return folder_of(path) end
  return path
end

-- `opts`:
--
--   most_files                                  how many files an agent is told of at once
--   levels                                      how many levels of folders below one are
--                                               searched outside Git
--   on_learned(principal, kind, path, scope)    optional: what an agent knows now, for
--                                               `restore_memory` when a session is opened again
function M.new(opts)
  local agents = {}   -- by principal: the files it has `read`, and what it was `reminded` of
  local contexts = {} -- which folders the calls of a tool use, by its name
  ---@type fun(principal: string, kind: 'read'|'reminder', path: string, scope?: string)
  local on_learned = opts.on_learned or function() end
  local instructions = {}

  local function memory(principal)
    agents[principal] = agents[principal] or { read = {}, reminded = {} }
    return agents[principal]
  end

  local function scope_key(root, scope) return scope .. ":" .. root end

  function instructions.restore_memory(principal, kind, path, scope)
    if kind == "read" then
      memory(principal).read[path] = true
    else
      memory(principal).reminded[scope_key(path, scope)] = true
    end
  end

  local function mark_read(principal, path)
    local read = memory(principal).read
    if read[path] or not IS_INSTRUCTION_FILE[basename(path)] then return end
    read[path] = true
    on_learned(principal, "read", path)
  end

  -- What belongs together with this folder: `done(scope)`, or `done(nil, err)`. `scope` has
  --
  --   root, scope       the folder that stands for all of it, and how that was found
  --   above             the instruction files that count beside those below
  --   below, depth      the folder to search, and how many levels of it. Without: all
  function instructions.resolve_scope(folder, done)
    folder = folder_of(folder)
    git_root(folder, function(root, err)
      if err then return done(nil, err) end
      if root then
        root = absolute(root)
        return done { root = root, scope = "git_repo", above = {}, below = root }
      end
      local above = files_above(folder)
      local nearest = files_of(folder)[1] or above[#above]
      done { root = nearest and parent(nearest) or folder, scope = nearest and "nearest_ancestor" or "subfolders",
        above = above, below = folder, depth = opts.levels }
    end)
  end

  local function files_in(scope, options)
    local read = options.principal and memory(options.principal).read or {}
    local below = files_below(scope.below, scope.depth)
    local paths = table.move(below, 1, #below, #scope.above + 1, scope.above)
    local found = { root = scope.root, scope = scope.scope, total = #paths, files = {} }
    found.truncated = #paths > opts.most_files
    for i = 1, math.min(#paths, opts.most_files) do
      found.files[i] = { path = seen_from(scope.root, paths[i]), read = read[paths[i]] == true }
    end
    return found
  end

  -- The files for `path`, a file or a folder: `done(found)`, or `done(nil, err)`.
  -- nefor.instruction_display makes a text of what was found. `options`:
  --
  --   cwd           where a relative path starts
  --   only_below    don't look further than this folder
  --   principal     optional: the agent, to say of each file whether it has `read` it
  function instructions.discover(path, options, done)
    local folder = folder_of(absolute(path, options.cwd))
    if options.only_below then
      return done(files_in({ root = folder, scope = "subfolders", above = {}, below = folder, depth = opts.levels }, options))
    end
    instructions.resolve_scope(folder, function(scope, err)
      if err then return done(nil, err) end
      done(files_in(scope, options))
    end)
  end

  -- The tools of an advertisement say in `context.folders` which folders their calls use.
  function instructions.learn_tools(tools)
    for _, tool in ipairs(tools) do contexts[tool.name] = tool.context end
  end

  function instructions.folders_of_call(tool_name, args, cwd)
    local folders, seen = {}, {}
    local context = contexts[tool_name] or {}
    for _, spec in ipairs(context.folders or {}) do
      local folder = folder_of_call(args, spec, cwd)
      if folder and not seen[folder] then
        seen[folder] = true
        folders[#folders + 1] = folder
      end
    end
    return folders
  end

  -- An agent calls a tool. For every folder it didn't use before, and that has instruction
  -- files, `notice(text, root, scope)`; then `done()`, or `done(err)` if Git had no answer.
  function instructions.remind(principal, call, cwd, notice, done)
    if call.tool == "read_file" then
      local path = path_argument(call.args, {}, cwd)
      if path then mark_read(principal, path) end
    end
    local folders = instructions.folders_of_call(call.tool, call.args, cwd)
    local reminded = memory(principal).reminded

    local function look_in(index)
      if not folders[index] then return done() end
      instructions.discover(folders[index], { cwd = cwd, principal = principal }, function(found, err)
        if err then return done(err) end
        local key = scope_key(found.root, found.scope)
        if found.total > 0 and not reminded[key] then
          reminded[key] = true
          notice(display.format_reminder(found), found.root, found.scope)
          on_learned(principal, "reminder", found.root, found.scope)
        end
        look_in(index + 1)
      end)
    end
    look_in(1)
  end

  return instructions
end

return M
