-- What an agent that writes workflows is told about MAG. The compiler sends
-- its own guide. The config chooses the libraries and examples to introduce.
--
-- `new(opts)` checks the configured files once, when the config starts.
--
--   reasoner_intro     the text before the guides
--   guides             { { title, path }, ... }, whole and in order
--   module_roots       { { name, path }, ... }, the folders the compiler searches.
--                      They give each public module the name it is imported by.
--   public_modules     { path | { path, purpose }, ... }, in prompt order.
--                      Other modules can be imported too.
--   toolsets           { manifest = path, names = { { key, name, ambient }, ... } }:
--                      the file that MAG reads the toolsets from, and the expression
--                      an author writes for each. With `ambient = false` one is
--                      checked, but no agent is told of it.
--   trailing_sections  { text, ... }, at the end
--
-- `context:compose(base, opts)` gives a whole prompt that starts with `base`. Its
-- `opts` give the compiler’s `guide` and the agent’s MAG `workspace`. An agent without tools
-- for MAG gets `mag_context = false`: only `base` and the sections at the end.
-- `opts.trailing_sections` come after those of `new`.

local approval = require("nefor.tool_approval")
local settings = require("core.settings")
local json = nefor.json

local M = {}
local Context = {}
Context.__index = Context

local function fail(message) error("mag-context: " .. message, 0) end

local function open_file(path)
  local file, problem = io.open(path, "rb")
  if not file then fail("cannot read " .. problem) end
  return file
end

local function read_file(path)
  local file = open_file(path)
  local text = file:read("a")
  file:close()
  return text
end

-- === Public modules ===

-- The compiler imports `<root>/a/b.mag` as `a.b`.
local function module_name(path, roots)
  local name = path:match("^(.*)%.mag$")
  if not name then fail("public module " .. path .. " is not a .mag source") end
  local found, listed = {}, {}
  for i, root in ipairs(roots) do
    local folder = root.path:gsub("/+$", "") .. "/"
    if name:sub(1, #folder) == folder then found[#found + 1] = name:sub(#folder + 1) end
    listed[i] = root.name .. " = " .. root.path
  end
  if #found ~= 1 then
    fail(("public module %s must be inside exactly one module root (it is inside %s); module roots: %s")
      :format(path, #found == 0 and "none" or "several", table.concat(listed, ", ")))
  end
  return (found[1]:gsub("/", "."))
end

local function read_public_modules(entries, roots)
  local modules, seen = {}, {}
  for i, entry in ipairs(entries) do
    if type(entry) == "string" then entry = { path = entry } end
    local name = module_name(entry.path, roots)
    if seen[name] then fail(("public_modules[%d] repeats module %s"):format(i, name)) end
    seen[name] = true
    open_file(entry.path):close()
    modules[i] = { name = name, purpose = entry.purpose }
  end
  return modules
end

local PUBLIC_MODULES_INTRO = [[Ask `mag-inspect` about the same modules your program imports. For example,
`{"query":"browse","target":"nefor"}` lists declarations. Use `doc` with
`nefor.Node` for one definition or `source` with a module name for its code
and comments.

For your own code, write a file such as `probe.mag` in your MAG workspace.
Use `type` with that filename for inferred types or `eval` for the value
of its last expression. Each query starts fresh and runs no workflow.
Import your other files and select the fields you need if the value is large.]]

local function public_modules_section(modules)
  local lines = { "## Public modules", "", PUBLIC_MODULES_INTRO, "" }
  for _, module in ipairs(modules) do
    local purpose = module.purpose and " — " .. module.purpose or ""
    lines[#lines + 1] = "- `" .. module.name .. "`" .. purpose
  end
  return table.concat(lines, "\n")
end

-- === Toolsets ===

local function are_tool_names(tools)
  if not json.is_array(tools) then return false end
  for i = 1, #tools do
    if type(tools[i]) ~= "string" or tools[i] == "" then return false end
  end
  return true
end

-- A toolset is its tools together with the approval policy they are called under,
-- and nothing else. MAG refuses the same mistakes, but only when a workflow uses it.
local function toolset_problem(set)
  if type(set) ~= "table" or json.is_array(set) then return "must be an object with `policy` and `tools`" end
  local policies = table.concat(approval.POLICIES, " or ")
  if set.policy == nil then return "does not state its approval policy (`policy`: " .. policies .. ")" end
  if not approval.is_policy(set.policy) then
    return "names unknown approval policy `" .. tostring(set.policy) .. "`; expected " .. policies
  end
  for field in pairs(set) do
    if field ~= "policy" and field ~= "tools" then
      return "has unknown key `" .. field .. "`; a toolset has exactly `policy` and `tools`"
    end
  end
  if not are_tool_names(set.tools) then return "field `tools` must be an array of tool names" end
end

local function read_toolsets(opts)
  local manifest, invalid = json.decode(read_file(opts.manifest))
  if invalid then fail("toolsets manifest " .. opts.manifest .. " is not valid JSON: " .. invalid) end
  if type(manifest) ~= "table" or json.is_array(manifest) then
    fail("toolsets manifest " .. opts.manifest .. " must be a JSON object")
  end
  if #opts.names == 0 then fail("toolsets.names must name at least one toolset") end
  local sets = {}
  for i, entry in ipairs(opts.names) do
    local set = manifest[entry.key]
    local problem = toolset_problem(set)
    if problem then fail(("toolsets manifest %s toolset `%s` %s"):format(opts.manifest, entry.key, problem)) end
    sets[i] = { name = entry.name, policy = set.policy, tools = set.tools, ambient = entry.ambient }
  end
  -- MAG gives an agent with this tool the results of its workflows.
  return sets, { name = manifest.starts_workflows, file = opts.manifest }
end

local TOOLSETS_INTRO = [[An agent is given one toolset: the tools it can call together with the
approval policy its calls are decided under. It can call only those tools, plus
the runtime's own result tools when its output is a typed value. Each toolset
below is a ready-made `Toolset`; `Toolset {policy: ..., tools: [...]}` builds
another. `ToolApprovalPolicy.ReadOnly` means the agent may only read: a call
that writes or has other effects is rejected in every permission mode.
`ToolApprovalPolicy.Default` is the configured approval behavior for the
current permission mode.]]

local function toolsets_section(sets)
  local lines = { "## Toolsets", "", TOOLSETS_INTRO }
  local intro_only = #lines
  for _, set in ipairs(sets) do
    if set.ambient ~= false then
      lines[#lines + 1] = ("\n`%s` — policy `ToolApprovalPolicy.%s`:\n"):format(set.name, set.policy)
      if #set.tools == 0 then lines[#lines + 1] = "(no tools)" end
      for _, tool in ipairs(set.tools) do lines[#lines + 1] = "- `" .. tool .. "`" end
    end
  end
  if #lines == intro_only then return nil end
  return table.concat(lines, "\n")
end

-- === The prompt ===

local function read_guide(guide)
  local text = read_file(guide.path)
  if text:match("^%s*#%s+([^\r\n]+)") == guide.title then return text end
  return "# " .. guide.title .. "\n\n" .. text
end

local WORKSPACE_RULES = [[This workspace is yours alone. The MAG source tools take paths relative to
it and reach no other workspace, and it is created by your first write.
Source modules you write here are importable by programs in this workspace
only; configured package roots remain immutable.]]

local function workspace_section(opts)
  if not opts.workspace then return nil end
  return "# MAG workspace\n\nWritable source directory: `" .. opts.workspace .. "`\n\n" .. WORKSPACE_RULES
end

local OPTIONS = {
  reasoner_intro = "string", guides = "table", module_roots = "table?",
  public_modules = "table?", toolsets = "table?", trailing_sections = "strings?",
}

function M.new(opts)
  local problem = settings.problem(opts, OPTIONS)
  if problem then fail(problem) end

  local about_mag = {}
  for _, guide in ipairs(opts.guides) do about_mag[#about_mag + 1] = read_guide(guide) end

  local references = { "# MAG references" }
  local modules = read_public_modules(opts.public_modules or {}, opts.module_roots or {})
  if #modules > 0 then references[#references + 1] = public_modules_section(modules) end
  local toolsets, workflow_tool = {}, nil
  if opts.toolsets then
    toolsets, workflow_tool = read_toolsets(opts.toolsets)
    references[#references + 1] = toolsets_section(toolsets)
  end
  if #references > 1 then about_mag[#about_mag + 1] = table.concat(references, "\n\n") end

  return setmetatable({
    selected_toolsets = toolsets, -- each { name, policy, tools }
    workflow_tool = workflow_tool, -- { name, file }: the tool that starts workflows, and who says so
    reasoner_intro = opts.reasoner_intro,
    about_mag = about_mag,
    trailing_sections = opts.trailing_sections or {},
  }, Context)
end

function Context:compose(base, opts)
  opts = opts or {}
  local sections = {}
  local function add(text)
    if text and text:match("%S") then sections[#sections + 1] = text end
  end
  add(base)
  if opts.mag_context ~= false then
    add(self.reasoner_intro)
    add(opts.guide)
    for _, section in ipairs(self.about_mag) do add(section) end
    add(workspace_section(opts))
  end
  for _, section in ipairs(self.trailing_sections) do add(section) end
  for _, section in ipairs(opts.trailing_sections or {}) do add(section) end
  return table.concat(sections, "\n\n---\n\n")
end

return M
