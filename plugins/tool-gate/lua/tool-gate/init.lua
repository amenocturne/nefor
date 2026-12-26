-- The gate can ask several tools and the user about a single call. Its answers
-- arrive as messages, so on_message receives every one, including mode changes.
local lines = require("libs.json-lines-plugin")

-- For configs that start their programs together. Start this command with
-- on_stdout and give the client its child as 'child'.
local function new(options)
  local command = { options.program }
  for _, tool in ipairs(options.deny or {}) do
    command[#command + 1] = "--deny"
    command[#command + 1] = tool
  end
  if options.file_tool_source then
    command[#command + 1] = "--file-tool-source"
    command[#command + 1] = options.file_tool_source
  end

  local client = lines.new {
    name = "tool-gate", command = command,
    on_ready = options.on_ready or function() end,
    on_line = assert(options.on_message, "tool-gate needs on_message"),
    on_failed = options.on_failed,
  }

  function client.tell(from, body)
    return client.send { from = from, body = body }
  end

  return client
end

local function start(options)
  return lines.start(new(options), options)
end

return { new = new, start = start }
