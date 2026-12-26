-- The program for files, pictures and commands. Several requests may run at once.
-- Give each one a string id. Its answer comes to on_result(id, reply), where reply
-- has output or error. A command can also send on_stream(id, line) meanwhile.
--
--   local files = assert(require("basic-tools").start {
--     program = executable, limits = limits,
--     on_result = function(id, reply) print(id, reply.output or reply.error) end,
--   })
--   assert(files.invoke("notes", "read_file", { path = "notes.txt" }))
--
-- See README.md for the operations and the limits.
local lines = require("libs.json-lines-plugin")

local function command(program, limits, prepared_writes_only)
  local args = {
    program,
    "--read-file-max-bytes", tostring(limits.result_bytes),
    "--edit-file-max-bytes", tostring(limits.edited_file_bytes),
    "--image-file-max-bytes", tostring(limits.image_file_bytes),
    "--sent-image-max-bytes", tostring(limits.sent_image_bytes),
    "--command-output-max-bytes", tostring(limits.command_output_bytes),
  }
  if prepared_writes_only then args[#args + 1] = "--prepared-writes-only" end
  return args
end

-- For a config that starts its programs together, such as examples/nefor-agent.
-- Start this one with its command and on_stdout and give it the child as `child`.
local function new(options)
  local result = assert(options.on_result, "basic-tools needs on_result")
  local client = lines.new {
    name = "basic-tools",
    command = command(options.program, options.limits, options.prepared_writes_only),
    on_ready = options.on_ready or function() end,
    on_failed = options.on_failed,
    on_line = function(line)
      if not line.stream then return result(line.id, line) end
      if options.on_stream then options.on_stream(line.id, line) end
    end,
  }

  function client.invoke(id, operation, args)
    return client.send { id = id, operation = operation, args = args }
  end

  function client.cancel(id)
    return client.send { id = id, operation = "capability.cancel" }
  end

  -- With prepared_writes_only a write is about the file the path leads to.
  -- Its id stays the same until the write is made or given up.
  function client.prepare_write(id, cwd, args)
    return client.send { id = id, operation = "write.prepare", cwd = cwd, args = args }
  end

  function client.execute_write(id, handle, args)
    return client.send { id = id, operation = "write.execute", handle = handle, args = args }
  end

  function client.discard_write(id)
    return client.send { id = id, operation = "write.discard" }
  end

  return client
end

local function start(options)
  local client = new(options)
  local child, err = nefor.spawn {
    command = client.command, on_stdout = client.on_stdout,
    on_stderr = options.on_stderr, on_exit = options.on_exit,
  }
  if not child then return nil, err end
  client.child = child
  return client
end

return { new = new, start = start }
