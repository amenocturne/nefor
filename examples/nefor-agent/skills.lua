-- Skills: instructions for one kind of work, which an agent loads when it needs them. A
-- skill is a folder with a SKILL.md, and config/settings.lua says where to look.
--
-- An agent hears of them by name: in its prompt (`context`), and when it begins to work
-- in another project that has its own (`deferred_project_notice`). It loads one with the
-- `skill` tool (`build`), which comes with a tool that finds a folder's instruction files.

local tool = require("libs.tool")
local display = require("nefor.tool_display")
local M = {}

-- Where the skills are that `folders` have for the project in `cwd`, by name. A name in two
-- folders means the one in the first.
local function skill_paths(folders, cwd)
  local paths = {}
  for _, folder in ipairs(folders) do
    local root = folder:sub(1, 1) == "/" and folder or cwd .. "/" .. folder
    for _, entry in ipairs(nefor.fs.list_dir(root) or {}) do
      if entry.is_dir and entry.name:match("^[%w_][%w_.-]*$") then
        local path = root .. "/" .. entry.name .. "/SKILL.md"
        if not nefor.fs.exists(path) then path = root .. "/" .. entry.name .. "/skill.md" end
        if nefor.fs.exists(path) and not paths[entry.name] then paths[entry.name] = path end
      end
    end
  end
  return paths
end

local function skill_names(folders, cwd)
  local names = {}
  for name in pairs(skill_paths(folders, cwd)) do names[#names + 1] = name end
  table.sort(names)
  return table.concat(names, ", ")
end

function M.context(folders, cwd)
  local names = skill_names(folders, cwd)
  if names == "" then return "" end
  return "## Available skills\n\nLoad a relevant skill by name before using its workflow: " .. names
end

-- What an agent is told about the skills of a project it enters (a function of the
-- project's folder), and what has to be done before that can be used. The project nefor
-- was started in is left out, since the prompt has its skills. Only Git knows which
-- folder that project begins in, and it answers later: until then no prompt is taken.
-- Nothing, when every folder is absolute: then no project brings skills.
function M.deferred_project_notice(folders, startup_cwd)
  local relative = {}
  for _, folder in ipairs(folders) do
    if folder:sub(1, 1) ~= "/" then relative[#relative + 1] = folder end
  end
  if #relative == 0 then return nil end
  local here

  local function notice(project)
    assert(here, "Startup project scope is not ready")
    local names = skill_names(relative, project)
    if project == here or names == "" then return nil end
    return ("Project skills for %s: %s. To load one, call skill with its name and this project path."):format(project, names)
  end

  local function prepare(resolve, done)
    resolve(startup_cwd, nil, startup_cwd, function(scope, err)
      if err then return done(nil, err) end
      here = scope.root
      done(true)
    end)
  end
  return notice, prepare
end

-- The tools, as an actor. `gate` is the name of the tool gate, `instruction_cwd` the
-- folder nefor was started in. A skill larger than max_skill_bytes is refused.
function M.build(folders, gate, instruction_cwd, max_skill_bytes)
  return require("libs.read-only-tools").build {
    gate = gate,
    instruction_cwd = instruction_cwd,
    instruction_actions = "actions",
    include = { "discover_instruction_files" },
    extra_tools = { tool.define {
      name = "skill",
      description = "Load an available workflow skill by name. Supply the project path to look up skills in that project.",
      display = {
        compact = { label = "load skill" },
        expanded = { label = "load skill", fields = display.fields({}) },
        result = { kind = "receipt", text = "skill loaded", fields = display.fields({}) },
      },
      parameters = { type = "object", properties = {
        name = { type = "string" }, path = { type = "string" },
      }, required = { "name" } },
      permission = "ReadOnly",
      approval = {
        ReadOnly = { decide = "safe", describe = tool.nothing },
        Default = { decide = "safe", describe = tool.nothing },
      },
      prepare = tool.nothing,
      execute = function(args, call)
        local path = skill_paths(folders, args.path or nefor.engine.cwd())[args.name]
        local file = path and io.open(path, "r")
        if not file then call.err("No readable skill named " .. args.name); return end
        local content = file:read(max_skill_bytes + 1)
        file:close()
        if not content then call.err("Skill is empty"); return end
        if #content > max_skill_bytes then
          call.err("Skill exceeds the tool result size limit"); return
        end
        call.ok(content)
      end,
    } },
  }
end

return M
