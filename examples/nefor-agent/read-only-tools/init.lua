-- Select the example's read-only instruction and skill tools. The same
-- configured folders supply the prompt's skill list and project notices.

local tool = require("libs.tool")
local display = require("nefor.tool_display")
local M = {}

local function skill_paths(folders, cwd)
  local paths = {}
  if cwd == nil then return paths end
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
  return names
end

function M.context(folders, cwd)
  local names = skill_names(folders, cwd)
  if #names == 0 then return "" end
  return "## Available skills\n\nLoad a relevant skill by name before using its workflow: " .. table.concat(names, ", ")
end

local function project_notice_for(folders, startup_root)
  return function(root)
    if root == startup_root then return nil end
    local names = skill_names(folders, root)
    if #names == 0 then return nil end
    return "Project skills for " .. root .. ": " .. table.concat(names, ", ")
      .. ". To load one, call skill with its name and this project path."
  end
end

local function relative_folders(folders)
  local relative = {}
  for _, folder in ipairs(folders) do
    if folder:sub(1, 1) ~= "/" then relative[#relative + 1] = folder end
  end
  return relative
end

-- Startup lists both absolute and relative folders. Project notices use only
-- relative folders and appear on entry into a different scope.
function M.project_notice(folders, startup_cwd)
  local relative = relative_folders(folders)
  if #relative == 0 then return nil end
  local startup_root = require("libs.instruction-files").resolve_scope(startup_cwd, nil, startup_cwd)
  return project_notice_for(relative, startup_root)
end

-- Compose the notice before providers are constructed. After live Git hello,
-- call prepare once with gate_spec.resolve_instruction_scope. Do not admit the
-- first prompt until prepare succeeds; on error use the startup failure path.
function M.deferred_project_notice(folders, startup_cwd)
  local relative = relative_folders(folders)
  if #relative == 0 then return nil end
  local prepared, started
  local function prepare(resolve, done)
    assert(not started, "Startup project scope already requested")
    started = true
    resolve(startup_cwd, nil, startup_cwd, function(scope, err)
      if err then return done(nil, err) end
      prepared = project_notice_for(relative, scope.root)
      done(true)
    end)
  end
  local function notice(root)
    assert(prepared, "Startup project scope is not ready")
    return prepared(root)
  end
  return notice, prepare
end

function M.build(folders, gate, instruction_cwd, actions)
  local skill_folders = {}
  for i, folder in ipairs(folders) do skill_folders[i] = folder end
  return require("libs.read-only-tools").build {
    gate = gate,
    instruction_cwd = instruction_cwd,
    instruction_actions = actions or "actions",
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
        local path = skill_paths(skill_folders, args.path or nefor.engine.cwd())[args.name]
        local file = path and io.open(path, "r")
        if not file then call.err("No readable skill named " .. args.name); return end
        local content = file:read(require("libs.model-context-policy").item_limit + 1)
        file:close()
        if not content then call.err("Skill is empty"); return end
        if #content > require("libs.model-context-policy").item_limit then
          call.err("Skill exceeds the tool result size limit"); return
        end
        call.ok(content)
      end,
    } },
  }
end

return M
