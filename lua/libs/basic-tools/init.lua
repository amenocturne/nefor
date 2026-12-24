-- Model-facing tools over the basic-tools capability plugin.
--
-- The `basic-tools` process executes capabilities; these definitions own what
-- a model sees and calls: names, descriptions, closed parameter schemas,
-- display contracts, `context` folder metadata, and what a call means under
-- each approval policy. Each `execute` forwards its validated arguments to the
-- capability of the same name.
--
--   require("libs.basic-tools").tools {
--     max_read_bytes = N,                    -- read_file cap, same as the process flag
--     invoke = function(call, capability, args) end,
--     cancel = function(call) end,           -- detach the waiter
--     decide_write = "safe" | { result, reason } | function(args, call) end,
--   } -> { tool definitions }
--
-- The composition decides what a
-- `write_file` call means for a `Default` caller. The example agent defers its
-- decision until native preparation resolves the destination. `write_file`
-- is always denied for a `ReadOnly`
-- caller, and the reading tools are safe for every caller.

local tool = require("libs.tool")
local approval = require("nefor.tool_approval")
local tool_display = require("nefor.tool_display")

local M = {}

local function field(label, source, path, kind, extra)
  local value = { label = label, select = { source = source, path = path }, kind = kind }
  for key, item in pairs(extra or {}) do value[key] = item end
  return value
end

local function display(label, primary, fields, result)
  return {
    compact = { label = label, primary = primary },
    expanded = { label = label, fields = tool_display.fields(fields) },
    result = result,
  }
end

local function file_path_context(cwd_arg)
  return { folders = { { from = "file_path", arg = "path", cwd_arg = cwd_arg } } }
end

-- Select the caller's root without resolving or authorizing the target. Native
-- preparation still owns symlink/parent resolution and pins the same target
-- it judged. Use this same spelling during assessment and execution.
local function rooted_write(args)
  local cwd, path = args.cwd, args.path
  if cwd == nil then return args end
  if path ~= "" and path:sub(1, 1) ~= "/" and path ~= "~" and path:sub(1, 2) ~= "~/" then
    path = (cwd:gsub("/+$", "")) .. "/" .. path
  end
  return { path = path, old_string = args.old_string, new_string = args.new_string }
end

function M.tools(opts)
  if type(opts) ~= "table" then error("basic-tools.tools: options must be a table", 2) end
  local max_read_bytes = opts.max_read_bytes
  if math.type(max_read_bytes) ~= "integer" or max_read_bytes < 1 then
    error("basic-tools.tools: max_read_bytes must be a positive integer", 2)
  end
  local invoke = opts.invoke
  if type(invoke) ~= "function" then
    error("basic-tools.tools: invoke must be a function", 2)
  end

  local decide_write = opts.decide_write
  if decide_write == nil then
    error("basic-tools.tools: decide_write is not defined; it is write_file's decision for a Default caller", 2)
  end

  local function define_action(spec)
    spec.cancel = opts.cancel
    return tool.define_action(spec, function(call, action)
      invoke(call, action.capability, action.args)
    end)
  end
  local write_decision = decide_write
  if type(decide_write) ~= "function" then
    local result, reason = decide_write, nil
    if type(decide_write) == "table" then result, reason = decide_write[1], decide_write[2] end
    local problem = approval.check_decision(result, reason)
    if problem then error("basic-tools.tools: invalid decide_write: " .. problem, 2) end
    write_decision = function() return result, reason end
  end

  return {
    define_action {
      name = "read_file",
      request = function(args)
        return { capability = "read_file", args = {
          path = args.path, cwd = args.cwd, offset = args.offset, max_bytes = args.max_bytes,
        } }
      end,
      description = "Read the UTF-8 contents of a regular file. Returns the file's text content or an error.",
      parameters = {
        type = "object",
        properties = {
          path = { type = "string", description = "Absolute or relative path to the file." },
          cwd = { type = "string", description = "Working directory. Relative paths are resolved against this." },
          offset = { type = "integer", description = "Byte offset to start reading from. Optional; defaults to 0." },
          max_bytes = {
            type = "integer",
            description = "Maximum bytes to read. Optional; maximum " .. max_read_bytes .. " bytes.",
            maximum = max_read_bytes,
          },
        },
        required = { "path" },
      },
      display = display("read file", field("path", "args", "path", "path"), {
        field("offset", "args", "offset", "scalar", { omit = "missing" }),
        field("max bytes", "args", "max_bytes", "bytes", { omit = "missing" }),
      }, { kind = "content", fields = tool_display.fields({
        field("content", "result", "$", "text", { max_lines = 20, max_bytes = 1600 }),
      }) }),
      context = file_path_context("cwd"),
      permission = approval.ReadOnly,
      decide = function() return approval.safe end,
    },
    define_action {
      name = "read_image",
      request = function(args)
        return { capability = "read_image", args = {
          path = args.path, cwd = args.cwd,
        } }
      end,
      description = "Read a regular image file for visual inspection. Returns image bytes and metadata; only vision-capable models can use the result.",
      parameters = {
        type = "object",
        properties = {
          path = { type = "string", description = "Absolute or relative path to the image file." },
          cwd = { type = "string", description = "Working directory. Relative paths are resolved against this." },
        },
        required = { "path" },
      },
      display = display("read image", field("path", "args", "path", "path"), {},
        { kind = "receipt", text = "image loaded", fields = tool_display.fields({
          field("media type", "result", "media_type", "scalar", { omit = "missing" }),
          field("filename", "result", "filename", "path", { omit = "missing" }),
          field("encoded bytes", "result", "data", "bytes", { omit = "missing" }),
        }) }),
      context = file_path_context("cwd"),
      permission = approval.ReadOnly,
      decide = function() return approval.safe end,
    },
    define_action {
      name = "write_file",
      validate = function(args)
        if args.cwd ~= nil and (type(args.cwd) ~= "string" or args.cwd:sub(1, 1) ~= "/"
            or args.cwd:find("%z")) then
          return "cwd must be an absolute directory path"
        end
      end,
      request = function(args)
        local target = rooted_write(args)
        return { capability = "write_file", args = {
          path = target.path, old_string = target.old_string, new_string = target.new_string,
        } }
      end,
      description = "Write a complete text file, or edit an existing text file by replacing one exact unique string. Without old_string, new_string becomes the complete file contents and existing content is overwritten. With old_string, exactly one match is replaced. Empty new_string is allowed.",
      parameters = {
        type = "object",
        properties = {
          path = { type = "string", description = "Absolute or relative path to the destination file." },
          cwd = { type = "string", description = "Optional absolute caller worktree root for a relative path. Does not grant write permission." },
          new_string = {
            type = "string",
            description = "New UTF-8 text. Without old_string this is the complete file content; with old_string this is the replacement text. May be empty.",
          },
          old_string = {
            type = "string",
            description = "Optional exact text to replace in an existing UTF-8 file. When present it must be non-empty and occur exactly once.",
          },
        },
        required = { "path", "new_string" },
        additionalProperties = false,
      },
      display = display("write file", field("path", "args", "path", "path"), {},
        { kind = "receipt", text = "file written", fields = tool_display.fields({}) }),
      context = file_path_context("cwd"),
      permission = approval.Default,
      decide = function(args, call) return approval.ask("decide_write", write_decision, rooted_write(args), call) end,
      read_only_rejection = "it writes a file",
    },
  }
end

return M
