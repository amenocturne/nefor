-- A compile can finish after a later request. Send an id and use in_reply_to
-- on the answer. Runs also publish progress, so on_message sees every message.
local lines = require("libs.json-lines-plugin")

-- For configs that start their programs together. Start this command with
-- on_stdout and give the client its child as 'child'.
local function new(options)
  local program = assert(options.program, "mag-plugin needs program")
  local nodes = assert(options.nodes, "mag-plugin needs nodes")
  local command = { program, "--nodes", nodes }
  if options.tool_gate then
    command[#command + 1] = "--tool-gate"
    command[#command + 1] = options.tool_gate
  end
  if options.file_tool_source then
    command[#command + 1] = "--file-tool-source"
    command[#command + 1] = options.file_tool_source
  end

  local client = lines.new {
    name = "mag", command = command,
    on_ready = options.on_ready or function() end,
    on_line = assert(options.on_message, "mag-plugin needs on_message"),
    on_failed = options.on_failed,
  }

  -- The sender matters. MAG uses it to decide who a run may act as.
  function client.tell(from, body)
    return client.send { from = from, body = body }
  end

  return client
end

local function start(options)
  return lines.start(new(options), options)
end

return { new = new, start = start }
