-- What a model reads about the workflow tools: names, descriptions and
-- parameters, and how the chat shows a call. What they do is in init.lua.
local mag = require("libs.mag-workspace")
local tool = require("libs.tool")
local tool_display = require("nefor.tool_display")
local field = tool_display.field

local FILE_FIELD = field("file", "args", "file", "path")
-- The file a workflow came from says more than its id.
local RUN_FIELD = {
  label = "run", kind = "scalar", omit = "missing",
  select = { source = "result", path = "invocation_label", fallback = { source = "args", path = "run_id" } },
}

local function display(label, primary, result, lifecycle)
  result.fields = tool_display.fields(result.fields or {})
  return {
    compact = { label = label, primary = primary },
    expanded = { label = label, fields = tool_display.fields {} },
    result = result,
    lifecycle = lifecycle,
  }
end

local FILE_DESCRIPTION = "MAG source path relative to your MAG workspace: a file name "
  .. "followed by .mag, like inspect.mag or checks/inspect.mag."

local function file_parameter(prefix)
  return { type = "string", pattern = mag.SOURCE_PATH_PATTERN, description = (prefix or "") .. FILE_DESCRIPTION }
end

-- The rule of the schema's pattern, in words.
local function file_problem(args)
  if type(args.file) ~= "string" then return nil end -- the schema says so
  local problem = mag.source_name_problem(args.file)
  return problem and ("argument `file` " .. problem) or nil
end

local function parameters(properties, required)
  return { type = "object", additionalProperties = false, properties = properties, required = required }
end

-- These touch only the caller's own files and workflows.
local ALWAYS_SAFE = {
  ReadOnly = { decide = "safe", describe = tool.nothing },
  Default = { decide = "safe", describe = tool.nothing },
}

-- `run` holds what each tool does, `(args, call)`. A workflow that ends within
-- `quick_ms` is the result of its call.
return function(run, quick_ms)
  return {
    tool.define {
      name = "mag-status",
      description =
        "Returns the current state of MAG workflow runs: all active runs and all that have ended, " ..
        "or a single run when run_id is given. It returns immediately; it doesn't wait for runs and " ..
        "isn't intended for polling.",
      parameters = parameters {
        run_id = { type = "string",
          description = "Optional graph run id. Omit to list all of them." },
        outputs = { type = "boolean", description =
          "With run_id, list typed outputs of an ended run, even a failed one. " ..
          "Reuse one with prior<T>(id, run_id, arrival_id) from nefor." },
      },
      display = display("graph status", RUN_FIELD,
        { kind = "content", fields = { field("state", "result", "$", "structured") } }),
      permission = "ReadOnly", approval = ALWAYS_SAFE,
      prepare = tool.nothing, execute = run.status,
    },
    tool.define {
      name = "mag-terminate",
      description =
        "Stops one active run, identified by run_id, and returns once the run confirms it has stopped. " ..
        "The lead isn't told of its end again; a worker that started it still gets its result.",
      parameters = parameters({
        run_id = { type = "string",
          description = "Required active graph run id to cancel. No implicit active-run fallback is supported." },
      }, { "run_id" }),
      display = display("terminate graph", RUN_FIELD,
        { kind = "content", fields = { field("outcome", "result", "$", "structured") } }),
      permission = "ReadOnly", approval = ALWAYS_SAFE,
      prepare = tool.nothing, execute = run.terminate,
    },
    tool.define {
      name = "mag-write-file",
      description =
        "Writes or edits a MAG source file in your own MAG workspace without running it.\n\n" ..
        "- new_string only: becomes the file's complete contents, creating or replacing the file.\n" ..
        "- old_string and new_string: replaces the single exact occurrence of old_string. If it occurs " ..
        "zero or several times, the file is unchanged and an error is returned.\n\n" ..
        "new_string may be empty. Paths are relative to your workspace, which no other caller can " ..
        "reach through these tools; absolute paths, .. segments and symlinks are rejected.",
      parameters = parameters({
        file = file_parameter(),
        new_string = { type = "string", description = "Complete contents or replacement text; may be empty." },
        old_string = { type = "string", description = "Optional non-empty exact text that must occur once." },
      }, { "file", "new_string" }),
      validate = file_problem,
      display = display("mag write file", FILE_FIELD, { kind = "receipt", text = "MAG source written" }),
      permission = "ReadOnly", approval = ALWAYS_SAFE,
      prepare = tool.nothing, execute = run.write,
    },
    tool.define {
      name = "mag-inspect",
      description =
        "Ask the MAG compiler about a library or a file without running a workflow. " ..
        "browse lists declarations, source reads the original module, doc follows a qualified name to its definition. " ..
        "type shows inferred bindings and the final type. eval also returns the last expression’s JSON value.",
      parameters = parameters({
        query = { type = "string", enum = { "browse", "doc", "source", "type", "eval" } },
        target = { type = "string", description =
          "Module for browse/source (nefor), qualified name for doc (nefor.Node), " ..
          "existing .mag file in your MAG workspace for type/eval (checks/inspect.mag)." },
      }, { "query", "target" }),
      display = display("mag inspect", { parts = {
        field("query", "args", "query", "scalar"), { text = " " }, field("target", "args", "target", "scalar"),
      } }, { kind = "content" }, "delayed"),
      permission = "ReadOnly", approval = ALWAYS_SAFE,
      prepare = tool.nothing, execute = run.inspect,
    },
    tool.define {
      name = "mag-preview",
      description =
        "Validates and compiles a MAG source file in your own MAG workspace without running it, " ..
        "and returns the complete node tree the workflow would run. The author can also show " ..
        "a compact view of how the steps connect. Compilation errors are returned as errors.",
      parameters = parameters({ file = file_parameter("Existing ") }, { "file" }),
      validate = file_problem,
      display = display("mag preview", FILE_FIELD, { kind = "content", fields = {
        field("author preview", "result", "workflow_preview", "text", { omit = "missing" }),
        field("workflow", "result", "workflow_tree", "text"),
      } }, "delayed"),
      permission = "ReadOnly", approval = ALWAYS_SAFE,
      prepare = tool.nothing, execute = run.preview,
    },
    tool.define {
      name = "mag-apply",
      description =
        "Runs MAG code. This is the easiest way to execute it: pass the code as content together " ..
        "with a file name, and this tool writes the file, validates and compiles it, and runs the " ..
        "workflow in one call. If validation or compilation fails, nothing runs and the error is " ..
        "returned.\n\n" ..
        "- file and content: writes content to file, replacing any existing contents, then runs it.\n" ..
        "- file only: runs the workflow already in that file.\n\n" ..
        "After a failed validation or compilation the file keeps what was written, so it can be fixed " ..
        "with a selective edit and run again. A run that finishes within " ..
        ("%g"):format(quick_ms / 1000) .. " seconds returns its output, or its " ..
        "failure together with the workflow tree. A longer run returns a run_id, the workflow tree, " ..
        "and how its result will reach you.",
      parameters = parameters({
        file = file_parameter(),
        content = { type = "string", description =
          "Optional complete source written to file before running, replacing any existing contents." },
      }, { "file" }),
      validate = file_problem,
      display = display("mag apply", FILE_FIELD, { kind = "receipt", text = "MAG graph applied", fields = {
        field("status", "result", "status", "status", { omit = "missing" }),
        field("run", "result", "run_id", "scalar", { omit = "missing" }),
        field("workflow", "result", "workflow_tree", "text", { omit = "missing" }),
      } }, "delayed"),
      -- Calling it needs nothing. What the workflow may do is decided by its nodes.
      permission = "ReadOnly",
      approval = {
        ReadOnly = {
          decide = run.judge,
          describe = "Your approval policy is ReadOnly: shell/script and process nodes whose commands "
            .. "are classified as read-only are permitted; command execution is not prohibited. Commands "
            .. "not established as read-only, or agents with a wider approval policy than yours, are rejected.",
        },
        Default = { decide = run.judge, describe = tool.nothing },
      },
      prepare = run.prepare, execute = run.apply,
    },
  }
end
