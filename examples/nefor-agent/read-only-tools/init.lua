local tool = require("libs.tool")
local display = require("libs.chat.tool_display")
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

function M.context(folders, cwd)
  local names = {}
  for name in pairs(skill_paths(folders, cwd)) do names[#names + 1] = name end
  table.sort(names)
  if #names == 0 then return "" end
  return "## Available skills\n\nLoad a relevant skill by name before using its workflow: " .. table.concat(names, ", ")
end

function M.build(folders)
  return require("libs.read-only-tools").build {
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
      approval = {
        ReadOnly = { decide = "safe", describe = tool.nothing },
        Default = { decide = "safe", describe = tool.nothing },
      },
      prepare = tool.nothing,
      execute = function(args, call)
        local path = skill_paths(folders, args.path or nefor.fs.getcwd())[args.name]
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
