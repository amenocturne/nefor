-- Unit tests for `lua/libs/instruction-files` — the generic instruction-file
-- discovery / reminder mechanism consumed by read-only-tools (the
-- discover_instruction_files tool) and the tool-gate compositor bridge
-- (per-tool-call reminders).
--
-- The stateful primitives are exercised against a throwaway fixture tree
-- built under `mktemp -d` (outside any git repo, so discovery is
-- deterministic and never sees the checkout's own AGENTS.md/CLAUDE.md).

local display = require("nefor.instruction_display")
local IF = require("libs.instruction-files")

local function assert_eq(actual, expected, msg)
  if actual ~= expected then
    error(string.format("assertion failed: %s\n  expected: %s\n  actual:   %s",
      msg or "values differ", tostring(expected), tostring(actual)), 2)
  end
end

local function assert_true(cond, msg)
  if not cond then error("assertion failed: " .. (msg or "(no message)"), 2) end
end

local function contains(haystack, needle)
  return type(haystack) == "string" and haystack:find(needle, 1, true) ~= nil
end

do
  assert_eq(IF._normalise("a//b/./c/"), "a/b/c", "normalise collapses //, /./ and trailing /")
  assert_eq(IF._normalise("./x/y"), "x/y", "normalise strips leading ./")
  assert_eq(IF._parent_dir("/a/b/c"), "/a/b", "parent_dir drops last segment")
  assert_eq(IF._parent_dir("/a"), "/", "parent_dir of top-level is /")
  assert_eq(IF._to_absolute("/already/abs"), "/already/abs", "to_absolute keeps absolute paths")
  assert_eq(IF._to_absolute("rel/path", "/base"), "/base/rel/path", "to_absolute joins base for relatives")
end

local function sh(cmd)
  local p = io.popen(cmd)
  local out = p and p:read("*l") or nil
  if p then p:close() end
  return out
end

local ROOT = sh("mktemp -d 2>/dev/null")
assert_true(type(ROOT) == "string" and #ROOT > 0, "mktemp produced a fixture root")
ROOT = IF._normalise(ROOT)

local function write_file(path, content)
  local f = assert(io.open(path, "w"))
  f:write(content or "x\n")
  f:close()
end

os.execute("mkdir -p '" .. ROOT .. "/sub'")
os.execute("mkdir -p '" .. ROOT .. "/node_modules/pkg'")
write_file(ROOT .. "/AGENTS.md", "# root agents\n")
write_file(ROOT .. "/sub/CLAUDE.md", "# sub claude\n")
write_file(ROOT .. "/other.txt", "not an instruction file\n")
-- Pruned dir: an instruction file here must NOT be discovered.
write_file(ROOT .. "/node_modules/pkg/AGENTS.md", "# should be pruned\n")

do
  local S = IF.new()
  local execute = os.execute
  local popen = io.popen
  os.execute = function() error("filesystem discovery must not execute a shell") end
  io.popen = function() error("subfolders discovery must not open a pipe") end
  local result = S.discover("sub", { scope = "subfolders", cwd = ROOT })
  os.execute, io.popen = execute, popen
  assert_eq(result.root, ROOT .. "/sub", "relative discovery uses caller cwd")
  assert_eq(result.files[1].relative_path, "CLAUDE.md", "relative scope finds the nested file")
  S.mark_read_for_tool_call("lead:fixture", "read_file", { path = "CLAUDE.md", cwd = "sub" }, ROOT)
  local after_read = S.discover("sub", { scope = "subfolders", cwd = ROOT, principal = "lead:fixture" })
  assert_eq(after_read.files[1].status, "read", "relative tool cwd and discovery agree")
end

-- Scope selection follows directory links; the traversal does not.
do
  local quote = require("nefor.shell").quote
  assert(os.execute("ln -s sub " .. quote(ROOT .. "/linked dir")))
  assert(os.execute("ln -s missing " .. quote(ROOT .. "/dangling")))
  local S = IF.new()
  local linked = S.discover("linked dir", { scope = "subfolders", cwd = ROOT })
  assert_eq(linked.root, ROOT .. "/linked dir", "directory link retains its lexical path")
  assert_eq(linked.total, 0, "find does not descend into the directory link")
  for _, path in ipairs({ "sub/CLAUDE.md", "sub/not yet created" }) do
    local result = S.discover(path, { cwd = ROOT })
    assert_eq(result.root, ROOT .. "/sub", "non-directory path falls back to its parent: " .. path)
    assert_eq(result.resolved_scope, "nearest_ancestor", "non-Git ancestor scope")
    assert_eq(result.files[1].relative_path, "CLAUDE.md", "ancestor scan finds the nested file")
  end
  local dangling = S.discover("dangling", { cwd = ROOT })
  assert_eq(dangling.root, ROOT, "dangling link falls back to its parent")
  assert_eq(dangling.resolved_scope, "nearest_ancestor", "non-Git ancestor scope")
  assert_eq(dangling.total, 2, "ancestor scan counts real files only")
  assert_eq(dangling.files[1].relative_path, "AGENTS.md", "root instruction sorts first")
  assert_eq(dangling.files[2].relative_path, "sub/CLAUDE.md", "nested instruction sorts second")
end

do
  local S = IF.new()
  local result = S.discover(ROOT, { scope = "subfolders" })
  assert_eq(#result.files, 2, "discovers both instruction files, prunes node_modules")
  assert_eq(result.total, 2, "total counts the two non-pruned files")
  assert_eq(result.status, "all files shown", "status reports all shown")

  local rels = {}
  for _, f in ipairs(result.files) do rels[f.relative_path] = f.status end
  assert_eq(rels["AGENTS.md"], "unread", "root AGENTS.md present and unread")
  assert_eq(rels["sub/CLAUDE.md"], "unread", "nested CLAUDE.md present with relative path")
end

do
  local S = IF.new()
  S.mark_read("lead:session-1", ROOT .. "/AGENTS.md")

  local all = S.discover(ROOT, { scope = "subfolders", principal = "lead:session-1" })
  local status_by_rel = {}
  for _, f in ipairs(all.files) do status_by_rel[f.relative_path] = f.status end
  assert_eq(status_by_rel["AGENTS.md"], "read", "marked file reports read")
  assert_eq(status_by_rel["sub/CLAUDE.md"], "unread", "unmarked file stays unread")

  local unread = S.discover(ROOT, {
    scope = "subfolders", principal = "lead:session-1", unread_only = true,
  })
  assert_eq(#unread.files, 1, "unread_only hides the read file")
  assert_eq(unread.files[1].relative_path, "sub/CLAUDE.md", "only the unread file remains")

  -- Non-instruction paths are ignored by mark_read.
  S.mark_read(nil, ROOT .. "/other.txt")
  local st = S._state("lead:session-1")
  assert_true(st.read_files[IF._normalise(ROOT .. "/other.txt")] == nil,
    "mark_read ignores non-instruction filenames")
end

do
  local S = IF.new()
  local result = S.discover(ROOT, { scope = "subfolders" })

  local discovery = display.format_discovery(result)
  assert_true(contains(discovery, "Instruction files for " .. ROOT),
    "format_discovery names the root")
  assert_true(contains(discovery, "unread"), "format_discovery groups unread files")
  assert_true(contains(discovery, "AGENTS.md"), "format_discovery lists a file")

  local reminder = display.format_reminder(result)
  assert_true(reminder:match("^Local instruction files available"),
    "format_reminder uses the reminder header the chat reducer matches on")
  assert_true(contains(reminder, "Contents are not loaded automatically"),
    "format_reminder tells the agent contents are not auto-loaded")

  assert_eq(display.format_reminder({ files = {} }), nil,
    "format_reminder returns nil when there is nothing to remind about")
end

do
  local S = IF.new()
  local n = S.record_tool_contexts_from_advertise({
    tools = {
      { name = "list_dir", context = { folders = { { from = "directory", arg = "path" } } } },
      { name = "no_context" },
    },
  })
  assert_eq(n, 1, "records only tools that carry a context table")

  local folders = S.folders_for_tool_call("list_dir", { path = ROOT })
  assert_eq(#folders, 1, "derives one folder from a directory-arg tool call")
  assert_eq(folders[1], ROOT, "derived folder is the normalised call path")

  assert_eq(#S.folders_for_tool_call("no_context", {}), 0,
    "a tool without context yields no folders")
end

do
  local S = IF.new()
  S.record_tool_contexts_from_advertise({
    tools = { { name = "list_dir", context = { folders = { { from = "directory", arg = "path" } } } } },
  })

  local emitted = {}
  local emitter = {
    valid = function() return true end,
    principal_key = function() return "lead:session-1" end,
    notice = function(text, opts)
      emitted[#emitted + 1] = { text = text, opts = opts }
      return true
    end,
  }

  local popen = io.popen
  io.popen = function() return nil, "cannot start Git" end
  local skipped, git_err = S.emit_reminders_for_tool_call("list_dir", { path = ROOT }, emitter)
  io.popen = popen
  assert_eq(skipped, 0, "a failed query cannot determine reminder scope")
  assert_eq(git_err.message, "cannot start Git", "Git I/O failure reaches the caller")
  local notice = emitter.notice
  emitter.notice = function() return nil, { kind = "transport", message = "notice refused" } end
  local count, err = S.emit_reminders_for_tool_call("list_dir", { path = ROOT }, emitter)
  assert_eq(count, 0, "a refused notice is not counted or remembered")
  assert_eq(err.message, "notice refused", "notice failure reaches the caller")
  emitter.notice = notice
  local first = S.emit_reminders_for_tool_call("list_dir", { path = "." }, emitter, ROOT)
  assert_eq(first, 1, "first folder-touching call emits one reminder")
  assert_eq(#emitted, 1, "emitter.notice called exactly once")
  assert_true(emitted[1].text:match("^Local instruction files available"),
    "emitted reminder carries the reminder header")
  assert_eq(emitted[1].opts.path, ROOT, "reminder is tagged with the touched root path")

  local second = S.emit_reminders_for_tool_call("list_dir", { path = ROOT }, emitter)
  assert_eq(second, 0, "the same lead session is not reminded twice")
  assert_eq(#emitted, 1, "no additional emission on the deduped call")

  local sibling = {
    valid = function() return true end,
    principal_key = function() return "subagent:session-1:run-2:scout.run-tool" end,
    notice = function(text, opts)
      emitted[#emitted + 1] = { text = text, opts = opts }
      return true
    end,
  }
  assert_eq(S.emit_reminders_for_tool_call("list_dir", { path = ROOT }, sibling), 1,
    "a sibling principal touching the same root has independent reminder state")
  assert_eq(#emitted, 2, "sibling notice is emitted exactly once")

  local same_actor_other_run = {
    valid = function() return true end,
    principal_key = function() return "subagent:session-1:run-3:scout.run-tool" end,
    notice = function(text, opts)
      emitted[#emitted + 1] = { text = text, opts = opts }
      return true
    end,
  }
  assert_eq(S.emit_reminders_for_tool_call(
      "list_dir", { path = ROOT }, same_actor_other_run), 1,
    "identical actor names in different runs remain distinct principals")
  assert_eq(#emitted, 3, "same-named actor in another run gets one notice")

  os.execute("mkdir -p '" .. ROOT .. "/other'")
  write_file(ROOT .. "/other/AGENTS.md", "# other agents\n")
  local concurrent = {
    valid = function() return true end,
    principal_key = function() return "subagent:session-1:run-4:builder.run-tool" end,
    notice = function(text, opts)
      emitted[#emitted + 1] = { text = text, opts = opts }
      return true
    end,
  }
  assert_eq(S.emit_reminders_for_tool_call(
      "list_dir", { path = ROOT .. "/other" }, concurrent), 1,
    "a concurrent principal in a different folder gets its own notice")
  assert_eq(#emitted, 4, "concurrent folder notice is emitted exactly once")

  local invalid = {
    valid = function() return false end,
    principal_key = function() return nil end,
  }
  assert_eq(S.emit_reminders_for_tool_call("list_dir", { path = ROOT }, invalid), 0,
    "missing or malformed provenance fails closed")
  local internal = S._state(nil)
  assert_true(internal.all_reminded_scopes._global == nil,
    "invalid scope never creates a global reminder bucket")
  assert_true(internal.all_read_files._global == nil,
    "invalid scope never creates a global read bucket")
end

-- Real filesystem parity against the previous physical find expression.
do
  local quote = require("nefor.shell").quote
  local root = ROOT .. "/parity"
  local function mkdir(path) assert(os.execute("mkdir -p " .. quote(path))) end
  local function link(target, path) assert(nefor.fs.symlink(target, path).ok) end
  mkdir(root .. "/a/b/c/d")
  mkdir(root .. "/node_modules/pkg")
  mkdir(root .. "/blocked")
  mkdir(root .. "/file-link")
  mkdir(root .. "/line\nbreak")
  mkdir(root .. "/a 'quoted' name")
  write_file(root .. "/a/b/c/AGENTS.md")
  write_file(root .. "/a/b/c/d/CLAUDE.md")
  write_file(root .. "/node_modules/pkg/AGENTS.md")
  write_file(root .. "/line\nbreak/AGENTS.md")
  write_file(root .. "/a 'quoted' name/CLAUDE.md")
  write_file(root .. "/blocked/AGENTS.md")
  assert(os.execute("chmod 000 " .. quote(root .. "/blocked")))
  assert(os.execute("mkfifo " .. quote(root .. "/CLAUDE.md")))
  link("a", root .. "/dir-link")
  link("../a/b/c/AGENTS.md", root .. "/file-link/AGENTS.md")
  link("missing", root .. "/file-link/CLAUDE.md")

  -- Not all filesystems can create non-UTF-8 names (notably APFS).
  local raw = root .. "/raw-\255"
  if os.execute("mkdir " .. quote(raw) .. " 2>/dev/null") then
    write_file(raw .. "/AGENTS.md")
    assert_eq(IF._folder_for_path(raw), raw, "directory predicate accepts path bytes")
  end

  local S = IF.new()
  local function compare(scope_root)
    local cmd = "find " .. quote(scope_root) .. [[ -maxdepth 4 \( -name .git -o -name target -o -name node_modules -o -name dist -o -name build -o -name .next -o -name .cache -o -name tmp \) -prune -o -type f \( -name AGENTS.md -o -name CLAUDE.md \) -print 2>/dev/null]]
    local pipe = assert(io.popen(cmd))
    local expected = {}
    for line in pipe:lines() do
      if line ~= "" then expected[#expected + 1] = IF._normalise(line) end
    end
    pipe:close()
    table.sort(expected)
    local result = S.discover(scope_root, { scope = "subfolders" })
    assert_eq(result.root, scope_root, "keeps lexical root")
    assert_eq(result.total, #expected, "find result count: " .. scope_root)
    for index, file in ipairs(result.files) do
      assert_eq(file.path, expected[index], "sorted find result: " .. scope_root)
    end
    assert_eq(#result.files, math.min(#expected, IF.RESULT_LIMIT), "limit follows sort")
    return result
  end

  -- Restore permissions before assertions can abort fixture cleanup.
  local ok, err = pcall(compare, root)
  assert(os.execute("chmod 700 " .. quote(root .. "/blocked")))
  assert(ok, err)
  compare(root .. "/node_modules")
  compare(root .. "/dir-link")
  for n = 55, 1, -1 do
    local dir = root .. string.format("/many/%02d", n)
    mkdir(dir)
    write_file(dir .. "/AGENTS.md")
  end
  local many = compare(root .. "/many")
  assert_eq(many.total, 55)
  assert_eq(many.files[50].relative_path, "50/AGENTS.md")

  local execute, popen = os.execute, io.popen
  local git_calls = 0
  os.execute = function() error("ancestor probe must not execute a shell") end
  io.popen = function(cmd, mode)
    assert(cmd:match("^git %-C "), "only Git may open a pipe")
    git_calls = git_calls + 1
    return popen(cmd, mode)
  end
  local linked = S.discover(root .. "/file-link")
  os.execute, io.popen = execute, popen
  assert_eq(git_calls, 1)
  assert_eq(linked.root, root .. "/file-link")
  assert_eq(linked.resolved_scope, "nearest_ancestor", "ancestor predicate follows a regular file link")
  assert_eq(linked.total, 0, "walk excludes file links even though the ancestor predicate follows them")
end

os.execute("rm -rf '" .. ROOT .. "'")

print("instruction_files discover_test: all assertions passed")
