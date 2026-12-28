-- The MAG files of the agents, and what is read from a compiled program.
local T = dofile(_repo_root .. "/lua/libs/lead-workflow/tests/harness.lua")
local mag = require("libs.mag-workspace")
local program = require("libs.mag-workspace.program")
local eq, has = T.eq, T.has

-- === Writing and editing ===

do -- a file is created, overwritten or edited in one place, in a folder that compiles
  T.fresh()
  local folder = T.lead_folder()
  local created = T.ask("mag-write-file", { file = "checks/edit.mag", new_string = "one two one" })
  eq(created.operation, "created")
  eq(created.source_path, folder .. "/checks/edit.mag")
  eq(T.read_file(folder .. "/mag.toml"), "version = 1\n")
  local manifest = assert(io.open(folder .. "/mag.toml", "w"))
  manifest:write("the author's")
  manifest:close()

  local function edit(old, new) return T.ask("mag-write-file", { file = "checks/edit.mag", old_string = old, new_string = new }) end
  eq(edit("two", "2").operation, "edited")
  eq(T.read_file(created.source_path), "one 2 one")
  has(edit("three", "3"), "old_string was not found in the file")
  has(edit("one", "1"), "old_string matched multiple locations; provide more context")
  has(edit("", "1"), "old_string must be a non-empty string")
  has(edit("2", "2"), "must differ")
  eq(T.read_file(created.source_path), "one 2 one", "a refused edit changes nothing")

  local overwritten = T.ask("mag-write-file", { file = "checks/edit.mag", new_string = "" })
  eq(overwritten.operation, "overwritten")
  has(overwritten.message, "Overwrote the entire file")
  eq(T.read_file(created.source_path), "")
  eq(T.read_file(folder .. "/mag.toml"), "the author's")
  eq(nefor.fs.create_file(folder .. "/mag.toml", "x"), nil, "also not when it was made at the same moment")
end

do -- every tool that takes a file says what is wrong with its name, before it does anything
  T.fresh()
  for _, name in ipairs { "mag-write-file", "mag-preview", "mag-apply" } do
    local args = { file = "notes.txt", new_string = name == "mag-write-file" and "x" or nil }
    has(T.ask(name, args), name .. ": argument `file` must name a MAG source file ending in `.mag`, "
      .. "like `inspect.mag`; got `notes.txt`")
    args.file = "checks/.mag"
    has(T.ask(name, args), "must name a file, like `inspect.mag`; got `checks/.mag`, which has no name before the extension")
  end
  eq(T.compiling(), nil)
  eq(nefor.fs.exists(T.lead_folder()), false)
end

do -- the schema's pattern, which some model hosts enforce, allows the same names
  local allowed = assert(require("nefor.json_schema.pattern").compile(mag.SOURCE_PATH_PATTERN))
  for _, name in ipairs { "a.mag", "dir/a.mag", "v1.2.mag", ".hidden.mag", ".mag", "dir/.mag", "mag", "a.txt", "a.mag.bak" } do
    eq(mag.source_name_problem(name) == nil, allowed(name), name)
  end
end

-- === One folder for each agent ===

do -- no path leads out of a folder, also not through a link
  T.fresh()
  T.ask("mag-write-file", { file = "mine.mag", new_string = "mine" })
  local folder = T.lead_folder()
  local outside = nefor.fs.data_root() .. "/outside"
  nefor.fs.mkdir_p(outside)
  assert(io.open(outside .. "/secret.mag", "w")):close()
  assert(os.execute(("ln -s '%s' '%s/link'"):format(outside, folder)))
  for file, problem in pairs {
    ["../mine.mag"] = "path traversal is not allowed", ["a/../../mine.mag"] = "path traversal is not allowed",
    [folder .. "/mine.mag"] = "absolute paths are not allowed", ["a//mine.mag"] = "file must be a normalized relative path",
    ["link/secret.mag"] = "symlink paths are not allowed",
  } do
    has(T.ask("mag-write-file", { file = file, new_string = "x" }), problem)
    has(T.ask("mag-preview", { file = file }), problem)
    has(T.ask("mag-inspect", { query = "eval", target = file }), problem)
    has(T.prepare(file, { args = { file = file, content = "x" } }).result().error, problem)
  end
  eq(T.read_file(outside .. "/secret.mag"), "")

  -- The whole folder could be a link too.
  assert(os.execute(("mv '%s' '%s' && ln -s '%s' '%s'"):format(folder, folder .. "-moved", outside, folder)))
  has(T.ask("mag-write-file", { file = "x.mag", new_string = "x" }), "symlink paths are not allowed")
end

do -- the lead keeps its folder for the session; an agent's follows its workflow and node
  T.fresh()
  local session = T.sessions_root .. "/" .. T.session_id .. "/mag"
  eq(T.lead_folder(), session .. "/lead")

  local review, review_llm, review_tool = T.agent_tree("reviewer", { "review" })
  local plain, plain_llm, plain_tool = T.agent_tree("Plain")
  local outer = T.start("outer.mag", { program = T.program(
    { { "reviewer.run-tool", "stub" }, { "Plain.run-tool", "stub" }, { "alone", "stub" } },
    { { path = { "review" }, members = {} }, review, review_llm, review_tool, plain, plain_llm, plain_tool,
      { path = { "alone" }, members = { "alone" } } }) }).run_id
  local function wrote(actor_id)
    return T.ask("mag-write-file", { file = "x.mag", new_string = actor_id }, T.worker(outer, actor_id)).source_path
  end
  local runs = session .. "/runs/" .. outer:gsub("%u", function(c) return ("%%%02X"):format(c:byte()) end)
  eq(wrote("reviewer.run-tool"), runs .. "/review/reviewer/x.mag")
  eq(wrote("Plain.run-tool"), runs .. "/%50lain/x.mag")
  eq(wrote("alone"), runs .. "/alone/x.mag", "a node that isn't part of another one has a folder of its own")
  has(T.ask("mag-write-file", { file = "x.mag", new_string = "" }, T.worker(outer, "nobody")), "actor nobody has no workflow node")
  has(T.ask("mag-write-file", { file = "x.mag", new_string = "" }, T.worker("mag-run-gone")), "the calling node's run is not known")

  -- It compiles there, and only there: another agent's modules are not found.
  local request = T.prepare("inner.mag", { by = T.worker(outer, "reviewer.run-tool") }).compile
  eq(request.source_dir, runs .. "/review/reviewer")
  T.same(request.module_roots, { request.source_dir })
  eq(request.entry, "inner.mag")
  has(T.ask("mag-preview", { file = "inner.mag" }, T.worker(outer, "Plain.run-tool")), "source unavailable: inner.mag")
  has(T.ask("mag-preview", { file = "inner.mag" }), "source unavailable: inner.mag")
  local inspect = { query = "type", target = "inner.mag" }
  has(T.ask("mag-inspect", inspect), "source unavailable: inner.mag")
  has(T.ask("mag-inspect", inspect, T.worker(outer, "Plain.run-tool")), "source unavailable: inner.mag")
  T.call("mag-inspect", inspect, T.worker(outer, "reviewer.run-tool"))
  local checked = T.last("mag.inspect")
  eq(checked.scope, "files")
  eq(checked.source_dir, request.source_dir)
  T.same(checked.module_roots, request.module_roots)
end

do -- two names never share a folder, also where `A` and `a` are the same
  local function folder(name) return T.folders.run_dir("s", name) end
  for name, expected in pairs { ["mag-run-1a_b"] = "mag-run-1a_b", ["v1.2"] = "v1.2", ["Review"] = "%52eview",
      ["a/b"] = "a%2Fb", ["a%2Fb"] = "a%252%46b", [".."] = "%2E.", ["я"] = "%D1%8F" } do
    eq(folder(name), T.sessions_root .. "/s/mag/runs/" .. expected)
  end
  has(select(2, folder(("a"):rep(256))), "workspace path segment is too long")
  has(select(2, folder("")), "without a name")
  has(select(2, T.folders.node_workspace("s", "run", {})), "requires a logical node path")
end

-- === What MAG is asked to compile ===

do -- the config's libraries come before the agent's own files, and the build cache is its choice
  T.fresh { dependency_module_roots = { "/deps/standard", "/deps/extra" } }
  local request = T.prepare("a.mag").compile
  eq(request.kind, "mag.load")
  T.same(request.module_roots, { "/deps/standard", "/deps/extra", T.lead_folder() })
  eq(request.cache_dir, nil)

  T.fresh { project_build = { cache_dir = "/cache", no_cache = true } }
  request = T.prepare("a.mag").compile
  eq(request.kind, "mag.build")
  eq(request.project_root, T.lead_folder())
  eq(request.cache_dir, "/cache")
  eq(request.no_cache, true)
end

do -- looking up a library doesn't need the agent to create a project first
  T.fresh { dependency_module_roots = { "/deps" }, inputs = { answer = 12 }, project_build = { cache_dir = "/cache" } }
  local call = T.call("mag-inspect", { query = "doc", target = "nefor.Node" })
  local request = T.last("mag.inspect")
  eq(request.scope, "libraries")
  T.same(request.module_roots, { "/deps" })
  eq(nefor.fs.exists(T.lead_folder()), false)
  T.mag("inspected", { in_reply_to = request.id, answer = "alias Node" })
  eq(call.result().output, "alias Node")
  has(T.ask("mag-inspect", { query = "eval", target = "data.json" }), "must name a MAG source")
  has(T.ask("mag-inspect", { query = "eval", target = "work.mag" }), "source unavailable")
  T.ask("mag-write-file", { file = "work.mag", new_string = "()" })
  local eval = { query = "eval", target = "work.mag" }
  call = T.call("mag-inspect", eval)
  request = T.last("mag.inspect")
  eq(request.scope, "project")
  eq(request.project_root, T.lead_folder())
  eq(request.cache_dir, nil)
  T.same(request.inputs, { answer = 12 })
  T.same(request.module_roots, { "/deps", T.lead_folder() })
  local answer = nefor.json.decode('{"type":"Unit","value":null,"bindings":[]}')
  T.mag("inspected", { in_reply_to = request.id, answer = answer })
  T.same(call.result().output, answer)
  call = T.call("mag-inspect", eval)
  T.mag("error", { in_reply_to = T.last("mag.inspect").id, message = "no such name" })
  eq(call.result().error, "mag-inspect: no such name")
  assert(os.remove(T.lead_folder() .. "/mag.toml"))
  call = T.call("mag-inspect", eval)
  eq(T.last("mag.inspect").scope, "files")
  eq(nefor.fs.exists(T.lead_folder() .. "/mag.toml"), false)
  T.cancel(call)
  T.mag("inspected", { in_reply_to = T.last("mag.inspect").id, answer = answer })
  eq(call.result(), nil)
  eq(T.last("mag.execute"), nil)
end

-- === Reading a compiled program ===

do -- what the author wrote stays as it is, also when it looks like one of MAG's own wrappers
  local authored = { constructor = "Static", value = { ["$mag"] = "packed-value", value = 1 } }
  local read = assert(program.read(T.program { { "node", "stub", authored } }))
  T.same(read.nodes, { { id = "node", factory = "nefor.factory.stub", params = authored } })
end

do -- a program that isn't wholly understood is refused, with the place: something in it could go unjudged
  for problem, change in pairs {
    ["must be a nefor.mag version 6 envelope"] = function(p) p.version = 4 end,
    ["program envelope has unknown field more"] = function(p) p.more = {} end,
    ["program envelope requires program"] = function(p) p.program = nil end,
    ["program has unknown field extra"] = function(p) p.program.extra = {} end,
    ["program requires routes"] = function(p) p.program.routes = nil end,
    ["program.actors must be a list"] = function(p) p.program.actors[3] = p.program.actors[1] end,
    ["program.actors[2] lacks a unique id"] = function(p) p.program.actors[2] = p.program.actors[1] end,
    ["program.actors[1].params must be"] = function(p) p.program.actors[1].params = {} end,
  } do
    local artifact = T.program { { "node", "stub" } }
    change(artifact)
    local read, found = program.read(artifact)
    eq(read, nil, problem)
    has(found, problem)
  end
end
