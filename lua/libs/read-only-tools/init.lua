-- Two tools that only read, and a source to offer them with those of a config:
--
--   discover_instruction_files   which AGENTS.md and CLAUDE.md files a folder has
--   skill                        loads a skill, a text about one kind of work
--
--   actor.spawn(require("libs.read-only-tools").build {
--     gate = "tool-gate",
--     include = { "skill" },       -- which of the two. Without it, neither
--     extra_tools = { ... },       -- optional: made with libs.tool
--     skills_dir = "...",          -- for `skill`: the folder with <name>/skill.md
--     instruction_cwd = "...",     -- for `discover_instruction_files`: where a relative path
--     instruction_actions = "...", --   starts, and the name of the actions actor, to ask Git
--   })
local tool = require("libs.tool")
local display = require("nefor.tool_display")
local instruction_display = require("nefor.instruction_display")
local instruction_files = require("libs.instruction-files")
local field, fields = display.field, display.fields

local NAME = "read-only-tools"

local ALWAYS_SAFE = {
  ReadOnly = { decide = "safe", describe = tool.nothing },
  Default = { decide = "safe", describe = tool.nothing },
}

-- === discover_instruction_files ===

local function discover_tool(cwd, instructions)
  return tool.define {
    name = "discover_instruction_files",
    description = "List AGENTS.md and CLAUDE.md instruction files available near a path. "
      .. "Does not read file contents. Use ordinary read_file on any file that seems relevant.",
    parameters = { type = "object", properties = {
      path = { type = "string", description = "Directory or file path to inspect. Defaults to '.'." },
      scope = { type = "string", enum = { "auto", "subfolders" },
        description = "auto: git repo when inside one, otherwise subfolders. subfolders: only below path." },
      unread_only = { type = "boolean", description = "Only show instruction files not read this session." },
    } },
    display = {
      compact = { label = "discover instructions", primary = field("path", "args", "path", "path", { omit = "missing" }) },
      expanded = { label = "discover instructions", fields = fields {
        field("scope", "args", "scope", "scalar", { omit = "missing" }),
        field("unread only", "args", "unread_only", "scalar", { omit = "missing" }),
      } },
      result = { kind = "content", fields = fields {
        field("status", "result", "$", "text", { max_lines = 80, max_bytes = 6400 }),
      } },
    },
    permission = "ReadOnly", approval = ALWAYS_SAFE,
    prepare = tool.nothing,
    execute = function(args, call)
      local options = { cwd = cwd, only_below = args.scope == "subfolders", unread_only = args.unread_only }
      instructions.discover(args.path or ".", options, function(found, err)
        if err then return call.err(err.message, { error_code = err.kind }) end
        call.ok(instruction_display.format_discovery(found))
      end)
    end,
  }
end

-- === skill ===

local function read_skill(folder, name)
  local path = folder .. "/" .. name:gsub("/skill%.md$", ""):gsub("%.md$", "") .. "/skill.md"
  local file, problem = io.open(path, "r")
  if not file then return nil, problem end
  local text = file:read("a")
  file:close()
  if not text or text == "" then return nil, "empty skill at " .. path end
  return text
end

local function read_skills(folder, names)
  local parts = {}
  for index, name in ipairs(names) do
    local text, problem = read_skill(folder, name)
    parts[index] = "--- skill: " .. name .. " ---\n" .. (text or "[error: " .. problem .. "]")
  end
  return table.concat(parts, "\n\n")
end

local function skill_tool(folder)
  return tool.define {
    name = "skill",
    description = "Load a workflow skill by name from the config's skills directory "
      .. "(" .. folder .. "/<name>/skill.md). Read the skill BEFORE acting on a "
      .. "task that matches its description — it carries the workflow, CLI "
      .. "usage, and conventions. Pass an array to load several at once.",
    parameters = { type = "object", required = { "name" }, properties = {
      name = { oneOf = { { type = "string" }, { type = "array", items = { type = "string" } } },
        description = "Skill name or array of skill names." },
    } },
    display = {
      compact = { label = "load skill", primary = field("source", "args", "name", "list") },
      expanded = { label = "load skill", fields = fields {} },
      result = { kind = "receipt", text = "skill loaded", fields = fields {
        field("status", "result", "$", "status", { sensitive = "omit" }),
      } },
    },
    permission = "ReadOnly", approval = ALWAYS_SAFE,
    prepare = tool.nothing,
    execute = function(args, call)
      local name = args.name
      if #name == 0 then return call.err("skill: name must list at least one skill") end
      if type(name) == "table" then return call.ok(read_skills(folder, name)) end
      local text, problem = read_skill(folder, name)
      if not text then return call.err("skill: " .. problem) end
      call.ok(text)
    end,
  }
end

-- === The source ===

local function build(opts)
  local tools = {}
  local git
  for _, name in ipairs(opts.include or {}) do
    if name == "discover_instruction_files" then
      local cwd = assert(opts.instruction_cwd, "read-only-tools: discover_instruction_files needs instruction_cwd")
      local actions = assert(opts.instruction_actions, "read-only-tools: discover_instruction_files needs instruction_actions")
      git = require("libs.instruction-files.git-root").new(NAME, actions)
      tools[#tools + 1] = discover_tool(cwd, instruction_files.new { git_root = git.root })
    elseif name == "skill" then
      tools[#tools + 1] = skill_tool(assert(opts.skills_dir, "read-only-tools: skill needs skills_dir"))
    else
      error("read-only-tools: there is no tool '" .. tostring(name) .. "' to include")
    end
  end
  for _, extra in ipairs(opts.extra_tools or {}) do tools[#tools + 1] = extra end

  local actor = tool.actor { source = tool.source { name = NAME, tools = tools }, gate = opts.gate }
  if git then
    local receive_call = actor.receive_msg
    function actor.receive_msg(entry)
      git.receive_msg(entry)
      receive_call(entry)
    end
  end
  return actor
end

return { build = build }
