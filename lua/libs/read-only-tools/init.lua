-- Config-selected instruction discovery and skill tools.
--
-- Advertised through tool-gate as source `read-only-tools`. Base tools are
-- opt-in through `build{ include = {...} }`: discover_instruction_files finds
-- repository AGENTS.md/CLAUDE.md paths, while skill loads an ordinary workflow
-- skill from the config. Neither is enabled by default.
--
-- Config-specific tools use `extra_tools = { tool.define { ... } }`, built with
-- `libs.tool`; their `execute` receives validated arguments and settles with
-- call.ok(text) or call.err(message). Included tools and extras share
-- advertisement and dispatch on every live gate hello.

local tool_protocol = require("nefor.tool_protocol")
local tool = require("libs.tool")
local envelope = require("core.envelope")
local instruction_display = require("nefor.instruction_display")
local instruction_files = require("libs.instruction-files")
local tool_display = require("nefor.tool_display")

local function field(label, source, path, kind, extra)
  local value = { label = label, select = { source = source, path = path }, kind = kind }
  for key, item in pairs(extra or {}) do value[key] = item end
  return value
end

local function display(label, primary, fields, result_kind, result_text, result_fields, lifecycle)
  return {
    compact = { label = label, primary = primary },
    expanded = { label = label, fields = tool_display.fields(fields) },
    result = { kind = result_kind, text = result_text, fields = tool_display.fields(result_fields) },
    lifecycle = lifecycle,
  }
end

local required_string = require("core.settings").required_string
local SOURCE_NAME = "read-only-tools"

local function discover_instruction_files(instructions, cwd, args, call)
  instructions.discover_deferred(args.path or ".", {
    cwd = cwd,
    scope = args.scope or "auto",
    unread_only = args.unread_only == true,
  }, function(result, err)
    if err then return call.err(err.message, { error_code = err.kind }) end
    call.ok(instruction_display.format_discovery(result))
  end)
  return tool.deferred
end

local function read_one_skill(skills_dir, raw_name)
  local name = raw_name:gsub("/skill%.md$", ""):gsub("%.md$", "")
  local path = skills_dir .. "/" .. name .. "/skill.md"
  local f, err = io.open(path, "r")
  if not f then
    return nil, tostring(err or ("no skill at " .. path))
  end
  local content = f:read("*a")
  f:close()
  if not content or #content == 0 then
    return nil, "empty skill at " .. path
  end
  return content, nil
end

local function skill(skills_dir, args, call)
  local name = args.name
  if type(name) == "string" then
    local content, err = read_one_skill(skills_dir, name)
    if not content then call.err("skill: " .. err); return end
    call.ok(content)
    return
  end
  if #name == 0 then
    call.err("skill: name must list at least one skill")
    return
  end
  local parts = {}
  for _, n in ipairs(name) do
    local content, err = read_one_skill(skills_dir, n)
    parts[#parts + 1] = "--- skill: " .. n .. " ---\n" ..
      (content or ("[error: " .. tostring(err) .. "]"))
  end
  call.ok(table.concat(parts, "\n\n"))
end

local function base_tools(skills_dir, cwd, instructions)
  return {
    tool.define {
      name = "discover_instruction_files",
      display = display("discover instructions", field("path", "args", "path", "path", { omit = "missing" }), { field("scope", "args", "scope", "scalar", { omit = "missing" }), field("unread only", "args", "unread_only", "scalar", { omit = "missing" }) }, "content", nil, { field("status", "result", "$", "text", { max_lines = 80, max_bytes = 6400 }) }),
      description =
        "List AGENTS.md and CLAUDE.md instruction files available near " ..
        "a path. Does not read file contents. Use ordinary read_file on " ..
        "any file that seems relevant.",
      parameters = {
        type = "object",
        properties = {
          path = {
            type = "string",
            description = "Directory or file path to inspect. Defaults to '.'.",
          },
          scope = {
            type = "string",
            enum = { "auto", "subfolders" },
            description =
              "auto: git repo when inside one, otherwise subfolders. " ..
              "subfolders: only below path.",
          },
          unread_only = {
            type = "boolean",
            description = "Only show instruction files not read this session.",
          },
        },
      },
      permission = "ReadOnly",
      approval = {
        ReadOnly = { decide = "safe", describe = tool.nothing },
        Default = { decide = "safe", describe = tool.nothing },
      },
      prepare = tool.nothing,
      execute = function(args, call) return discover_instruction_files(instructions, cwd, args, call) end,
    },
    skills_dir and tool.define {
      name = "skill",
      display = display("load skill", field("source", "args", "name", "list"), {}, "receipt", "skill loaded", { field("status", "result", "$", "status", { sensitive = "omit" }) }),
      description =
        "Load a workflow skill by name from the config's skills directory " ..
        "(" .. skills_dir .. "/<name>/skill.md). Read the skill BEFORE acting on a " ..
        "task that matches its description — it carries the workflow, CLI " ..
        "usage, and conventions. Pass an array to load several at once.",
      parameters = {
        type = "object",
        properties = {
          name = {
            oneOf = {
              { type = "string" },
              { type = "array", items = { type = "string" } },
            },
            description = "Skill name or array of skill names.",
          },
        },
        required = { "name" },
      },
      permission = "ReadOnly",
      approval = {
        ReadOnly = { decide = "safe", describe = tool.nothing },
        Default = { decide = "safe", describe = tool.nothing },
      },
      prepare = tool.nothing,
      execute = function(args, call) skill(skills_dir, args, call) end,
    },
  }
end

-- build{ include = { "skill", ... }, extra_tools = { tool.define { ... } } }
--   -> actor spec. Supply instruction_cwd for omitted or relative discovery paths.
--
-- Base tools are OPT-IN: only the names listed in `include` are registered and
-- advertised. Adding a new base tool to this lib therefore cannot leak into any
-- config until that config lists it — no silent contamination. `extra_tools`
-- registers config-specific tools through the same source.
local function build(opts)
  opts = opts or {}
  local include = opts.include or {}
  local extra_tools = opts.extra_tools or {}
  local gate, gate_err = required_string(opts.gate, "read-only-tools gate")
  if gate_err then return nil, gate_err end

  local skills_dir
  for _, name in ipairs(include) do
    if name == "skill" then
      local err
      skills_dir, err = required_string(opts.skills_dir, "read-only-tools skills_dir")
      if err then return nil, err end
    elseif name == "discover_instruction_files" then
      local _, err = required_string(opts.instruction_cwd, "read-only-tools instruction_cwd")
      if err then return nil, err end
    end
  end
  local git = opts.instruction_actions and require("libs.instruction-files.git-root").new {
    caller = SOURCE_NAME, actions = opts.instruction_actions,
  }
  local instructions = instruction_files.new { git_root_query = git and git.query }
  local base_by_name = {}
  for _, definition in ipairs(base_tools(skills_dir, opts.instruction_cwd, instructions)) do
    base_by_name[definition.name] = definition
  end

  local tools, included = {}, {}
  for _, name in ipairs(include) do
    local definition = base_by_name[name]
    if not definition then
      error("read-only-tools.build: unknown base tool '" .. tostring(name) ..
        "' in include (known: discover_instruction_files, skill)")
    end
    if included[name] then
      error("read-only-tools.build: base tool '" .. name .. "' listed twice in include")
    end
    included[name] = true
    tools[#tools + 1] = definition
  end
  for _, definition in ipairs(extra_tools) do
    tools[#tools + 1] = definition
  end

  local source
  local function publish(body)
    local admitted, err = envelope.checked_emit_as(SOURCE_NAME, nil, body)
    if admitted then return end
    if body.kind == tool_protocol.prepared.kind or body.kind == tool_protocol.stream.kind
        or (body.kind == tool_protocol.result.kind and body.error_code ~= "output_rejected") then
      return source.result(body.id, {
        error = "read-only-tools: response could not be published", error_code = "output_rejected",
      })
    end
    nefor.log.error("read-only-tools: publication refused", { id = body.id, kind = body.kind, error = tostring(err) })
  end
  source = tool.source { name = SOURCE_NAME, tools = tools, emit = publish }
  local spec = tool.actor { source = source, gate = gate }
  if git then
    local receive_tool = spec.receive_msg
    spec.receive_msg = function(entry, before_attachment)
      git.receive_msg(entry, before_attachment)
      receive_tool(entry, before_attachment)
    end
  end
  return spec
end

return { build = build }
