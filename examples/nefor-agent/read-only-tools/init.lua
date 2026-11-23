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

-- Project notices are live per-agent context, not transcript messages. The
-- runtime binds the tool dispatcher to its model actor through conversation_peer.
function M.project_announcements(folders, startup_cwd)
  local relative = {}
  for _, folder in ipairs(folders) do
    if folder:sub(1, 1) ~= "/" then relative[#relative + 1] = folder end
  end
  local agents = {}
  local function key(invocation)
    if type(invocation) ~= "table" or not invocation.conversation_id
        or not invocation.model_actor_id then return nil end
    return nefor.json.encode({ invocation.session_id, invocation.conversation_id,
      invocation.model_actor_id })
  end

  local function enter(invocation, root)
    local agent = key(invocation)
    if not agent or root == startup_cwd or #relative == 0 then return end
    agents[agent] = agents[agent] or {}
    local projects = agents[agent]
    if projects[root] ~= nil then return end
    local names = skill_names(relative, root)
    if #names == 0 then return end
    projects[root] = {
      role = "system",
      content = "Project skills for " .. root .. ": " .. table.concat(names, ", ")
        .. ". To load one, call skill with its name and this project path.",
    }
  end

  local function completion_context(request, context)
    local invocation = request.invocation
    local agent = key(invocation)
    local projects = agent and agents[agent]
    if not projects or invocation.conversation_id ~= request.conversation_id then return context end
    local roots = {}
    for root, notice in pairs(projects) do
      if notice then roots[#roots + 1] = root end
    end
    if #roots == 0 then return context end
    table.sort(roots)
    local function append(messages)
      local out = {}
      for index, message in ipairs(messages or {}) do out[index] = message end
      for _, root in ipairs(roots) do out[#out + 1] = projects[root] end
      return out
    end
    local projected = {}
    for field, value in pairs(context) do projected[field] = value end
    projected.messages = append(context.messages)
    if context.compaction then projected.tail_messages = append(context.tail_messages) end
    return projected, function()
      for _, root in ipairs(roots) do projects[root] = false end
    end
  end

  return { enter = enter, completion_context = completion_context }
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
