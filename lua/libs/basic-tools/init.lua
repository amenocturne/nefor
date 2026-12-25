-- The tools for files and pictures, as a model sees them. The program `basic-tools` does
-- the work, and lua/libs/compositors/tools.lua brings the two together.
--
--   require("libs.basic-tools").tools {
--     max_read_bytes = N,                 how much one call of read_file can read, which the
--                                         program is told too
--     invoke = function(call, operation, args) end,
--     cancel = function(call) end,        nobody waits for the call any more
--     decide_write = decision,            what a write means for an agent with the policy
--                                         Default, as `decide` of libs.tool
--     decide_own_write = decision,        optional: the same for one with the policy ReadOnly,
--   }                                     which can write only in its own folder then, and
--                                         otherwise nowhere

local tool = require("libs.tool")
local approval = require("nefor.tool_approval")
local tool_display = require("nefor.tool_display")
local field = tool_display.field

local M = {}

-- For the gate: the folder of `path` has instruction files the agent should know.
local FOLDERS = { folders = { { from = "file_path", arg = "path", cwd_arg = "cwd" } } }

local SAFE = { decide = approval.safe, describe = tool.nothing }
local READS = { ReadOnly = SAFE, Default = SAFE }

local NO_WRITES = "it writes a file"
local OWN_WRITES = "Your approval policy is ReadOnly, so you can write only in your own folder. Any other call to this tool is rejected."

local function display(label, fields, result)
  return {
    compact = { label = label, primary = field("path", "args", "path", "path") },
    expanded = { label = label, fields = tool_display.fields(fields) },
    result = result,
  }
end

-- A relative path in the folder that the agent names. The program finds out where links
-- lead, so what is decided about has to be spelled like what is written.
local function write_args(args)
  local path = args.path
  local rooted = path == "" or path == "~" or path:sub(1, 1) == "/" or path:sub(1, 2) == "~/"
  if args.cwd and not rooted then path = args.cwd:gsub("/+$", "") .. "/" .. path end
  return { path = path, old_string = args.old_string, new_string = args.new_string }
end

local function absolute_cwd(args)
  local cwd = args.cwd
  if cwd ~= nil and (type(cwd) ~= "string" or cwd:sub(1, 1) ~= "/" or cwd:find("%z")) then
    return "cwd must be an absolute directory path"
  end
end

local function of_write_args(decide)
  if type(decide) ~= "function" then return decide end
  return function(args, call) return decide(write_args(args), call) end
end

function M.tools(opts)
  local read_only = { decide = { approval.denied, NO_WRITES }, describe = approval.read_only_rejection(NO_WRITES) }
  if opts.decide_own_write then
    read_only = { decide = of_write_args(opts.decide_own_write), describe = OWN_WRITES }
  end

  return {
    tool.define {
      name = "read_file",
      description = "Read the UTF-8 contents of a regular file. Returns the file's text content or an error.",
      parameters = {
        type = "object",
        properties = {
          path = { type = "string", description = "Absolute or relative path to the file." },
          cwd = { type = "string", description = "Working directory. Relative paths are resolved against this." },
          offset = { type = "integer", description = "Byte offset to start reading from. Optional; defaults to 0." },
          max_bytes = {
            type = "integer",
            description = "Maximum bytes to read. Optional; maximum " .. opts.max_read_bytes .. " bytes.",
            maximum = opts.max_read_bytes,
          },
        },
        required = { "path" },
      },
      display = display("read file", {
        field("offset", "args", "offset", "scalar", { omit = "missing" }),
        field("max bytes", "args", "max_bytes", "bytes", { omit = "missing" }),
      }, { kind = "content", fields = tool_display.fields {
        field("content", "result", "$", "text", { max_lines = 20, max_bytes = 1600 }),
      } }),
      context = FOLDERS, permission = approval.ReadOnly, approval = READS,
      prepare = tool.nothing, cancel = opts.cancel,
      execute = function(args, call)
        opts.invoke(call, "read_file", { path = args.path, cwd = args.cwd, offset = args.offset, max_bytes = args.max_bytes })
      end,
    },
    tool.define {
      name = "read_image",
      description = "Read a regular image file for visual inspection. Returns image bytes and metadata; only vision-capable models can use the result.",
      parameters = {
        type = "object",
        properties = {
          path = { type = "string", description = "Absolute or relative path to the image file." },
          cwd = { type = "string", description = "Working directory. Relative paths are resolved against this." },
        },
        required = { "path" },
      },
      display = display("read image", {}, { kind = "receipt", text = "image loaded", fields = tool_display.fields {
        field("media type", "result", "media_type", "scalar", { omit = "missing" }),
        field("filename", "result", "filename", "path", { omit = "missing" }),
        field("encoded bytes", "result", "data", "bytes", { omit = "missing" }),
      } }),
      context = FOLDERS, permission = approval.ReadOnly, approval = READS,
      prepare = tool.nothing, cancel = opts.cancel,
      execute = function(args, call) opts.invoke(call, "read_image", { path = args.path, cwd = args.cwd }) end,
    },
    tool.define {
      name = "write_file",
      description = "Write a complete text file, or edit an existing text file by replacing one exact unique string. Without old_string, new_string becomes the complete file contents and existing content is overwritten. With old_string, exactly one match is replaced. Empty new_string is allowed.",
      validate = absolute_cwd,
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
      display = display("write file", {}, { kind = "receipt", text = "file written", fields = tool_display.fields {} }),
      context = FOLDERS, permission = approval.Default,
      approval = {
        ReadOnly = read_only,
        Default = { decide = of_write_args(opts.decide_write), describe = tool.nothing },
      },
      prepare = tool.nothing, cancel = opts.cancel,
      execute = function(args, call) opts.invoke(call, "write_file", write_args(args)) end,
    },
  }
end

return M
