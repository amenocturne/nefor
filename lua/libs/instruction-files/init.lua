-- Generic instruction-file discovery primitives.
--
-- This library has no runtime side effects on its own. Callers choose when
-- to discover files, track reads, format reminders, and emit messages.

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
  local ok = os.execute(string.format("[ -d %s ] 2>/dev/null", shell_quote(p)))
  return ok == true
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
  local pipe = io.popen(cmd, "r")
  if not pipe then return nil end
  local out = pipe:read("*l")
  pipe:close()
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

local function file_exists(p)
  if type(p) ~= "string" or p == "" then return false end
  local ok = os.execute(string.format("[ -f %s ] 2>/dev/null", shell_quote(p)))
  return ok == true
end

local function has_instruction_file(dir)
  for _, name in ipairs(M.INSTRUCTION_FILENAMES) do
    if file_exists(dir .. "/" .. name) then return true end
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

local function resolve_scope(path, scope, base)
  local requested = scope == "subfolders" and "subfolders" or "auto"
  local folder = folder_for_path(path, base)
  if folder == "" then folder = normalise(to_absolute(path or ".", base)) end
  if requested == "auto" then
    local root = git_root(folder, base)
    if root then
      return root, "git_repo", nil
    end
    local ancestor = nearest_ancestor_with_instructions(folder, M.NON_GIT_MAX_UP)
    if ancestor then
      return ancestor, "nearest_ancestor", M.NON_GIT_MAX_DOWN
    end
  end
  return folder, "subfolders", M.NON_GIT_MAX_DOWN
end

local function find_instruction_files(root, max_depth)
  if type(root) ~= "string" or root == "" then return {}, 0 end
  local names = {}
  for _, name in ipairs(M.INSTRUCTION_FILENAMES) do
    names[#names + 1] = "-name " .. shell_quote(name)
  end
  local prunes = {
    ".git",
    "target",
    "node_modules",
    "dist",
    "build",
    ".next",
    ".cache",
    "tmp",
  }
  local prune_terms = {}
  for _, name in ipairs(prunes) do
    prune_terms[#prune_terms + 1] = "-name " .. shell_quote(name)
  end
  local depth_flag = ""
  if type(max_depth) == "number" and max_depth > 0 then
    depth_flag = " -maxdepth " .. tostring(max_depth)
  end
  local cmd = "find " .. shell_quote(root) ..
              depth_flag ..
              " \\( " .. table.concat(prune_terms, " -o ") ..
              " \\) -prune -o -type f \\( " ..
              table.concat(names, " -o ") ..
              " \\) -print 2>/dev/null"
  local pipe = io.popen(cmd, "r")
  if not pipe then return {}, 0 end
  local files = {}
  for line in pipe:lines() do
    if type(line) == "string" and line ~= "" then
      files[#files + 1] = normalise(line)
    end
  end
  pipe:close()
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

local function append_group(lines, title, files)
  if #files == 0 then return end
  lines[#lines + 1] = ""
  lines[#lines + 1] = title
  for _, file in ipairs(files) do
    lines[#lines + 1] = "- " .. file.relative_path
  end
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

function M.new()
  local reminded_scopes = {}
  local read_files = {}
  local tool_contexts = {}
  local S = {}

  function S.mark_read(principal, path, base)
    if type(path) ~= "string" or path == "" then return end
    local abs = normalise(to_absolute(path, base))
    if not is_instruction_file(abs) then return end
    local reads = bucket(read_files, principal)
    if reads then reads[abs] = true end
  end

  local function status_for_file(principal, path)
    local reads = bucket(read_files, principal, false)
    return reads and reads[path] and "read" or "unread"
  end

  function S.discover(path, opts)
    opts = opts or {}
    local root, resolved_scope, max_depth = resolve_scope(path or ".", opts.scope, opts.cwd)
    local files, total = find_instruction_files(root, max_depth)
    local result_files = {}
    for _, path in ipairs(files) do
      local read_status = status_for_file(opts.principal, path)
      if not opts.unread_only or read_status ~= "read" then
        result_files[#result_files + 1] = {
          path = path,
          relative_path = relative_path(root, path),
          kind = basename(path),
          status = read_status,
        }
      end
    end
    return {
      scope = opts.scope == "subfolders" and "subfolders" or "auto",
      resolved_scope = resolved_scope,
      root = root,
      status = status_for(total, #files),
      files = result_files,
      total = total,
    }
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

  function S.emit_reminders_for_tool_call(tool_name, args, emitter, cwd)
    if type(emitter) ~= "table" or emitter.valid() ~= true then return 0 end
    local principal = emitter.principal_key()
    if type(principal) ~= "string" or principal == "" then return 0 end
    S.mark_read_for_tool_call(principal, tool_name, args, cwd)

    local folders = S.folders_for_tool_call(tool_name, args, cwd)
    if #folders == 0 then return 0 end

    local reminders = bucket(reminded_scopes, principal)
    if not reminders then return 0 end
    local count = 0
    for _, folder in ipairs(folders) do
      local result = S.discover(folder, { scope = "auto", principal = principal, cwd = cwd })
      if result.total and result.total > 0 then
        local key = result.resolved_scope .. ":" .. result.root
        if not reminders[key] then
          local text = S.format_reminder(result)
          if text then
            local notice_id = principal .. ":" .. key
            if emitter.notice(text, {
              notice_id = notice_id,
              path = result.root,
              dir = result.root,
            }) then
              reminders[key] = true
              count = count + 1
            end
          end
        end
      end
    end
    return count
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

  S.format_discovery = M.format_discovery
  S.format_reminder = M.format_reminder
  S._normalise = normalise
  S._parent_dir = parent_dir
  S._to_absolute = to_absolute
  S._folder_for_path = folder_for_path
  S._git_root = git_root

  return S
end

function M.format_discovery(result)
  if type(result) ~= "table" then return "No instruction files found." end
  if type(result.files) ~= "table" or #result.files == 0 then
    return "No instruction files found for " .. tostring(result.root or ".") .. "."
  end

  local unread = {}
  local read = {}
  for _, file in ipairs(result.files) do
    if file.status == "read" then
      read[#read + 1] = file
    else
      unread[#unread + 1] = file
    end
  end

  local lines = {
    "Instruction files for " .. tostring(result.root),
    "status: " .. tostring(result.status),
  }
  append_group(lines, "unread", unread)
  append_group(lines, "read", read)
  if result.status and result.status:match("^truncated results") then
    lines[#lines + 1] = ""
    lines[#lines + 1] =
      "Hint: call again with scope=\"subfolders\" on a narrower path."
  end
  return table.concat(lines, "\n")
end

function M.format_reminder(result)
  if type(result) ~= "table" or type(result.files) ~= "table" or #result.files == 0 then
    return nil
  end
  return "Local instruction files available for " .. tostring(result.root) ..
         "\n" .. "status: " .. tostring(result.status) ..
         "\n\n" .. M.format_discovery(result):gsub("^Instruction files for [^\n]+\nstatus: [^\n]+\n\n?", "") ..
         "\n\nContents are not loaded automatically. Read any that seem relevant."
end

local default = M.new()

function M.mark_read(...) return default.mark_read(...) end
function M.discover(...) return default.discover(...) end
function M.record_tool_contexts_from_advertise(...)
  return default.record_tool_contexts_from_advertise(...)
end
function M.folders_for_tool_call(...) return default.folders_for_tool_call(...) end
function M.mark_read_for_tool_call(...) return default.mark_read_for_tool_call(...) end
function M.emit_reminders_for_tool_call(...)
  return default.emit_reminders_for_tool_call(...)
end
function M._reset() return default._reset() end
function M._state(...) return default._state(...) end

M.resolve_scope = resolve_scope
M._normalise = normalise
M._parent_dir = parent_dir
M._to_absolute = to_absolute
M._folder_for_path = folder_for_path
M._git_root = git_root

return M
