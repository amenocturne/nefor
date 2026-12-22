-- Generic instruction-file discovery primitives.
--
-- This library has no runtime side effects on its own. Callers choose when
-- to discover files, track reads, format reminders, and emit messages.

local instruction_display = require("nefor.instruction_display")

local M = {}

M.RESULT_LIMIT = 50
M.INSTRUCTION_FILENAMES = { "AGENTS.md", "CLAUDE.md" }

local function scope_key(principal)
  if type(principal) == "string" and principal ~= "" then return principal end
  return nil
end

local function bucket(tbl, principal, create)
  local key = scope_key(principal)
  if not key then return nil end
  local b = tbl[key]
  if not b and create ~= false then
    b = {}
    tbl[key] = b
  end
  return b
end

local function to_absolute(p, base)
  if type(p) ~= "string" or p == "" then return "" end
  if p:sub(1, 1) == "/" then return p end
  assert(type(base) == "string" and base ~= "", "instruction-files: relative path needs a base directory")
  return base .. "/" .. p
end

local function normalise(p)
  if p == "" then return "" end
  p = p:gsub("/+", "/")
  p = p:gsub("/%./", "/")
  if p:sub(1, 2) == "./" then p = p:sub(3) end
  if #p > 1 and p:sub(-2) == "/." then p = p:sub(1, -3) end
  if #p > 1 and p:sub(-1) == "/" then p = p:sub(1, -2) end
  return p
end

local function parent_dir(p)
  if p == "" or p == "/" then return "/" end
  local last_slash = p:match("()/[^/]*$")
  if last_slash == nil then return "/" end
  if last_slash == 1 then return "/" end
  return p:sub(1, last_slash - 1)
end

local function basename(p)
  return tostring(p or ""):match("([^/]+)$") or ""
end

local shell_quote = require("nefor.shell").quote

local function is_directory(p)
  if type(p) ~= "string" or p == "" then return false end
  return nefor.fs.is_dir(p)
end

local function is_instruction_file(path)
  local name = basename(path)
  for _, candidate in ipairs(M.INSTRUCTION_FILENAMES) do
    if name == candidate then return true end
  end
  return false
end

local function folder_for_path(path, base)
  local abs = normalise(to_absolute(path, base))
  if abs == "" then return "" end
  if is_directory(abs) then return abs end
  return parent_dir(abs)
end

local function git_root(path, base)
  local folder = folder_for_path(path, base)
  if folder == "" then return nil end
  local cmd = "git -C " .. shell_quote(folder) ..
              " rev-parse --show-toplevel 2>/dev/null"
  local pipe, open_err = io.popen(cmd, "r")
  if not pipe then return nil, { kind = "git_query", message = open_err } end
  local out, read_err = pipe:read("*l")
  pipe:close()
  if read_err then return nil, { kind = "git_query", message = read_err } end
  if type(out) == "string" and out ~= "" then
    return normalise(out)
  end
  return nil
end

local function relative_path(root, path)
  if path == root then return "." end
  local prefix = root
  if prefix:sub(-1) ~= "/" then prefix = prefix .. "/" end
  if path:sub(1, #prefix) == prefix then return path:sub(#prefix + 1) end
  return path
end

M.NON_GIT_MAX_UP = 5
M.NON_GIT_MAX_DOWN = 4

local function has_instruction_file(dir)
  for _, name in ipairs(M.INSTRUCTION_FILENAMES) do
    if nefor.fs.is_file(dir .. "/" .. name) then return true end
  end
  return false
end

local function nearest_ancestor_with_instructions(folder, max_up)
  local cur = folder
  for _ = 1, max_up do
    if has_instruction_file(cur) then return cur end
    local up = parent_dir(cur)
    if up == cur then break end
    cur = up
  end
  return nil
end

local function scope_folder(path, base)
  local folder = folder_for_path(path, base)
  if folder == "" then folder = normalise(to_absolute(path or ".", base)) end
  return folder
end

local function resolved_scope(folder, scope, root)
  if scope ~= "subfolders" then
    if root then return normalise(root), "git_repo", nil end
    local ancestor = nearest_ancestor_with_instructions(folder, M.NON_GIT_MAX_UP)
    if ancestor then
      return ancestor, "nearest_ancestor", M.NON_GIT_MAX_DOWN
    end
  end
  return folder, "subfolders", M.NON_GIT_MAX_DOWN
end

local function resolve_scope(path, scope, base)
  local folder = scope_folder(path, base)
  if scope == "subfolders" then return resolved_scope(folder, scope) end
  local root, err = git_root(folder, base)
  if err then return nil, err end
  return resolved_scope(folder, scope, root)
end

local pruned = {
  [".git"] = true,
  target = true,
  node_modules = true,
  dist = true,
  build = true,
  [".next"] = true,
  [".cache"] = true,
  tmp = true,
}

local function find_instruction_files(root, max_depth)
  if type(root) ~= "string" or root == "" or pruned[basename(root)] then return {}, 0 end
  local fs = nefor.fs
  local bounded = type(max_depth) == "number" and max_depth > 0
  local files = {}
  local function add_file(path)
    -- Keep the old find -print / Lua line-reader representation, including
    -- nonempty line fragments for names containing a newline.
    for line in path:gmatch("[^\n]+") do
      files[#files + 1] = normalise(line)
    end
  end

  if is_instruction_file(root) and fs.is_regular_file(root) then
    add_file(root)
  else
    local dirs = { { path = root, depth = 0 } }
    while #dirs > 0 do
      local dir = table.remove(dirs)
      local entries = fs.list_dir_physical(dir.path)
      -- As with find, an unreadable or vanished branch does not discard siblings.
      local prefix = dir.path == "/" and "/" or dir.path .. "/"
      local depth = dir.depth + 1
      for _, entry in ipairs(entries or {}) do
        if not pruned[entry.name] then
          if entry.kind == "directory" and (not bounded or depth < max_depth) then
            dirs[#dirs + 1] = { path = prefix .. entry.name, depth = depth }
          elseif entry.kind == "file" and is_instruction_file(entry.name) then
            add_file(prefix .. entry.name)
          end
        end
      end
    end
  end
  table.sort(files)
  local total = #files
  while #files > M.RESULT_LIMIT do
    table.remove(files)
  end
  return files, total
end

local function status_for(total, shown)
  if total == 0 then return "no instruction files found" end
  if shown >= total then return "all files shown" end
  return "truncated results, shown first " .. shown .. " out of " .. total
end

local function resolve_arg_path(args, spec, action_cwd)
  local arg_name = spec.arg or "path"
  local raw = args[arg_name]
  if type(raw) ~= "string" or raw == "" then
    raw = spec.default
  end
  if type(raw) ~= "string" or raw == "" then return nil end
  local cwd_arg = spec.cwd_arg or "cwd"
  local base = type(args[cwd_arg]) == "string" and args[cwd_arg] or nil
  if action_cwd then
    base = base and base ~= "" and to_absolute(base, action_cwd) or action_cwd
  elseif base == "" then
    base = nil
  end
  return normalise(to_absolute(raw, base))
end

function M.new(opts)
  local observer = opts and opts.record_memory
  local query = opts and opts.git_root_query
  local reminded_scopes = {}
  local read_files = {}
  local tool_contexts = {}
  local S = {}

  function S.mark_read(principal, path, base)
    if type(path) ~= "string" or path == "" then return end
    local abs = normalise(to_absolute(path, base))
    if not is_instruction_file(abs) then return end
    local reads = bucket(read_files, principal)
    if reads and not reads[abs] and (not observer or observer(principal, "read", abs) ~= false) then
      reads[abs] = true
    end
  end

  -- A saved observation restores bookkeeping only. Do not rediscover paths,
  -- read a file, emit a notice, or invoke the live admission observer.
  function S.restore_memory(principal, kind, path, scope)
    if type(path) ~= "string" or path:sub(1, 1) ~= "/" or normalise(path) ~= path then return end
    if kind == "read" and scope == nil and is_instruction_file(path) then
      local reads = bucket(read_files, principal)
      if reads then reads[path] = true end
    elseif kind == "reminder" and (scope == "git_repo" or scope == "nearest_ancestor" or scope == "subfolders") then
      local reminders = bucket(reminded_scopes, principal)
      if reminders then reminders[scope .. ":" .. path] = true end
    end
  end

  local function status_for_file(principal, path)
    local reads = bucket(read_files, principal, false)
    return reads and reads[path] and "read" or "unread"
  end

  local function discover_at(discover_opts, root, resolved, max_depth)
    local files, total = find_instruction_files(root, max_depth)
    local result_files = {}
    for _, file_path in ipairs(files) do
      local read_status = status_for_file(discover_opts.principal, file_path)
      if not discover_opts.unread_only or read_status ~= "read" then
        result_files[#result_files + 1] = {
          path = file_path,
          relative_path = relative_path(root, file_path),
          kind = basename(file_path),
          status = read_status,
        }
      end
    end
    return {
      scope = discover_opts.scope == "subfolders" and "subfolders" or "auto",
      resolved_scope = resolved,
      root = root,
      status = status_for(total, #files),
      files = result_files,
      total = total,
    }
  end

  function S.discover(path, discover_opts)
    assert(not query, "Use discover_deferred with a managed Git query")
    discover_opts = discover_opts or {}
    local root, mode, depth = resolve_scope(path or ".", discover_opts.scope, discover_opts.cwd)
    if not root then return nil, mode end
    return discover_at(discover_opts, root, mode, depth)
  end

  function S.resolve_scope_deferred(path, scope, base, done)
    local folder = scope_folder(path or ".", base)
    local function finish(root, err)
      if err then return done(nil, err) end
      local resolved, mode, depth = resolved_scope(folder, scope, root)
      return done({ root = resolved, scope = mode, depth = depth })
    end
    if scope == "subfolders" then return finish(nil) end
    if query then return query(folder, finish) end
    return done(nil, { kind = "peer_unavailable", message = "No managed Git worktree root query configured" })
  end

  function S.discover_deferred(path, discover_opts, done)
    discover_opts = discover_opts or {}
    S.resolve_scope_deferred(path, discover_opts.scope, discover_opts.cwd, function(scope, err)
      if err then return done(nil, err) end
      return done(discover_at(discover_opts, scope.root, scope.scope, scope.depth))
    end)
  end

  function S.record_tool_contexts_from_advertise(body)
    if type(body) ~= "table" or type(body.tools) ~= "table" then return 0 end
    local count = 0
    for _, tool in ipairs(body.tools) do
      if type(tool) == "table"
          and type(tool.name) == "string"
          and type(tool.context) == "table" then
        tool_contexts[tool.name] = tool.context
        count = count + 1
      end
    end
    return count
  end

  function S.folders_for_tool_call(tool_name, args, action_cwd)
    if type(args) ~= "table" then args = {} end
    local context = tool_contexts[tool_name]
    if type(context) ~= "table" or type(context.folders) ~= "table" then
      return {}
    end

    local seen = {}
    local folders = {}
    for _, spec in ipairs(context.folders) do
      if type(spec) == "table" then
        local folder = nil
        if spec.from == "cwd" then
          local raw = args[spec.arg or "cwd"] or spec.default or "."
          folder = normalise(to_absolute(raw, action_cwd))
        else
          local resolved = resolve_arg_path(args, spec, action_cwd)
          if resolved then
            if spec.from == "file_path" then
              folder = parent_dir(resolved)
            elseif spec.from == "path_or_file" then
              folder = is_directory(resolved) and resolved or parent_dir(resolved)
            elseif spec.from == "directory" then
              folder = resolved
            end
          end
        end
        if type(folder) == "string" and folder ~= "" and not seen[folder] then
          seen[folder] = true
          folders[#folders + 1] = folder
        end
      end
    end
    return folders
  end

  function S.mark_read_for_tool_call(principal, tool_name, args, cwd)
    if tool_name ~= "read_file" or type(args) ~= "table" then return end
    local path = resolve_arg_path(args, { arg = "path", cwd_arg = "cwd" }, cwd)
    if path then S.mark_read(principal, path, cwd) end
  end

  local function reminder_work(tool_name, args, emitter, cwd)
    if type(emitter) ~= "table" or emitter.valid() ~= true then return end
    local principal = emitter.principal_key()
    if type(principal) ~= "string" or principal == "" then return end
    S.mark_read_for_tool_call(principal, tool_name, args, cwd)
    return principal, S.folders_for_tool_call(tool_name, args, cwd)
  end

  local function emit_reminder(principal, emitter, result)
    if result.total == 0 then return 0 end
    local reminders = bucket(reminded_scopes, principal)
    local key = result.resolved_scope .. ":" .. result.root
    if reminders[key] then return 0 end
    local text = instruction_display.format_reminder(result)
    if not text then return 0 end
    local sent, err = emitter.notice(text, {
      notice_id = principal .. ":" .. key, path = result.root, dir = result.root,
    })
    if not sent then return 0, err end
    if not observer or observer(principal, "reminder", result.root, result.resolved_scope) ~= false then
      reminders[key] = true
    end
    return 1
  end

  function S.emit_reminders_for_tool_call(tool_name, args, emitter, cwd)
    local principal, folders = reminder_work(tool_name, args, emitter, cwd)
    local count = 0
    for _, folder in ipairs(folders or {}) do
      local result, err = S.discover(folder, { cwd = cwd, principal = principal })
      if err then return count, err end
      local emitted, notice_err = emit_reminder(principal, emitter, result)
      if notice_err then return count, notice_err end
      count = count + emitted
    end
    return count
  end

  function S.emit_reminders_deferred(tool_name, args, emitter, cwd, live, done)
    if not live() then return done(0) end
    local principal, folders = reminder_work(tool_name, args, emitter, cwd)
    if not folders then return done(0) end
    local count = 0
    local function step(i)
      if not folders[i] or not live() then return done(count) end
      S.discover_deferred(folders[i], { cwd = cwd, principal = principal }, function(result, err)
        if err then return done(count, err) end
        if not live() then return done(count) end
        local emitted, notice_err = emit_reminder(principal, emitter, result)
        if notice_err then return done(count, notice_err) end
        count = count + emitted
        return step(i + 1)
      end)
    end
    return step(1)
  end

  function S._reset()
    reminded_scopes = {}
    read_files = {}
    tool_contexts = {}
  end

  function S._state(principal)
    return {
      reminded_scopes = bucket(reminded_scopes, principal, false) or {},
      read_files = bucket(read_files, principal, false) or {},
      tool_contexts = tool_contexts,
      all_reminded_scopes = reminded_scopes,
      all_read_files = read_files,
    }
  end

  S._normalise = normalise
  S._parent_dir = parent_dir
  S._to_absolute = to_absolute
  S._folder_for_path = folder_for_path
  S._git_root = git_root

  return S
end

M.resolve_scope = resolve_scope
M._normalise = normalise
M._parent_dir = parent_dir
M._to_absolute = to_absolute
M._folder_for_path = folder_for_path
M._git_root = git_root

return M
