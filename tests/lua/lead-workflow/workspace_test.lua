-- The MAG files of the agents, and what is read from a compiled program.
local T = dofile(_repo_root .. "/tests/lua/lead-workflow/harness.lua")
local json = nefor.json
local mag = require("libs.mag-workspace")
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
  eq(nefor.fs.create_file(folder .. "/mag.toml", "x").ok, false, "also not when it was made at the same moment")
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
    has(T.prepare(file, { args = { file = file, content = "x" } }).result().error, problem)
  end
  eq(T.read_file(outside .. "/secret.mag"), "")

  -- The whole folder could be a link too.
  assert(os.execute(("mv '%s' '%s' && ln -s '%s' '%s'"):format(folder, folder .. "-moved", outside, folder)))
  has(T.ask("mag-write-file", { file = "x.mag", new_string = "x" }), "workspace is a symlink")
end

do -- the lead keeps its folder for the session; an agent's follows its workflow and node
  T.fresh()
  local session = T.sessions_root .. "/" .. T.session_id .. "/mag"
  eq(T.lead_folder(), session .. "/lead")

  local review, review_llm, review_tool = T.agent_tree("reviewer", { "review" })
  local plain, plain_llm, plain_tool = T.agent_tree("Plain")
  local outer = T.start("outer.mag", { program = T.program(
    { { "reviewer.run-tool", "stub" }, { "Plain.run-tool", "stub" }, { "alone", "stub" } }, nil,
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

  -- An agent that a template makes while the workflow runs has one as well.
  T.mag("nodes_declared", { run_id = outer, nodes = { { path = { "each" }, members = {} },
    { path = { "each", "0" }, members = { "each.0" } } } })
  eq(wrote("each.0"), runs .. "/each/x.mag")
end

do -- two names never share a folder, also where `A` and `a` are the same
  for name, folder in pairs { ["mag-run-1a_b"] = "mag-run-1a_b", ["v1.2"] = "v1.2", ["Review"] = "%52eview",
      ["a/b"] = "a%2Fb", ["a%2Fb"] = "a%252%46b", [".."] = "%2E.", ["я"] = "%D1%8F" } do
    eq(mag.encode_segment(name), folder)
  end
  local _, problem = mag.encode_segment(("a"):rep(256))
  has(problem, "workspace path segment is too long")
  eq(mag.encode_segment(""), nil)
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

-- === Reading a compiled program ===

local function operation(message)
  return { id = "each", on = {}, captures = {}, expressions = {}, template = { actors = {}, messages = { { content = message } } } }
end

do -- what the author wrote stays as it is, also when it looks like one of MAG's own wrappers
  local authored = { constructor = "Static", value = { ["$mag"] = "packed-value", value = 1 } }
  local program = T.program { { "node", "stub", authored } }
  program.program.operations = { operation { constructor = "Static", value = T.packed(authored) } }
  program.program.operations[2] = operation { constructor = "Expression", value = "item" }
  local before = json.decode(json.encode(program))
  local decoded = assert(mag.decode_artifact(program))
  T.same(decoded.modification.actors[1].params, authored)
  T.same(decoded.operations[1].template.messages[1].content.value, authored)
  eq(decoded.operations[2].template.messages[1].content.value, "item")
  T.same(program, before, "the program that will run is not changed")
end

do -- a program this nefor can't read is refused, with the place
  local function problem_of(change)
    local program = T.program({ { "node", "stub" } }, { { "each", { { "item", "stub" } } } })
    change(program)
    local decoded, problem = mag.decode_artifact(program)
    eq(decoded, nil)
    return problem
  end
  has(problem_of(function(p) p.version = 3 end), "must be a nefor.mag version 4 envelope")
  has(problem_of(function(p) p.kind = "other" end), "unsupported or malformed variant")
  has(problem_of(function(p) p.delta = {} end), "program envelope has unknown field delta")
  has(problem_of(function(p) p.program.initial.extra = {} end), "program.initial has unknown field extra")
  has(problem_of(function(p) p.program.initial.routes = nil end), "program.initial requires routes")
  has(problem_of(function(p) p.program.initial.result.from = {} end), "program.initial.result.from requires")
  has(problem_of(function(p) p.program.initial.actors[1].params = {} end), "program.initial.actors[1].params must be")
  has(problem_of(function(p) p.program.operations[1].extra = 1 end), "program.operations[1] has unknown field extra")
  for _, content in ipairs { "text", { constructor = "Other", value = 1 }, { constructor = "Expression", value = 1 },
      { constructor = "Static", value = 1 } } do
    has(problem_of(function(p) p.program.operations[1] = operation(content) end),
      "program.operations[1].template.messages[1].content")
  end
end

do -- a change to a running workflow is read the same way
  local initial = T.program({ { "node", "stub", { n = 1 } } }).program.initial
  initial.result = nil
  local decoded = assert(mag.decode_artifact { format = "nefor.mag", version = 4, kind = "delta", delta = initial })
  eq(decoded.kind, "delta")
  eq(decoded.modification.actors[1].params.n, 1)
end
