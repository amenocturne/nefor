-- A client for a program that speaks JSON lines.
--
-- The plugin is a plain program that knows nothing about nefor: it reads one
-- JSON object per line on stdin and writes one per line on stdout. By the
-- repository's convention it writes `{"ready":true}` once it can take work.
-- The config decides what reaches the bus, including whether and when to
-- announce the program as ready.
--
--   local plugin = require("libs.json-lines-plugin").new {
--     name = "basic-tools", command = { binary },
--     on_ready = function() ... end,     -- the plugin wrote {"ready":true}
--     on_line = function(value) ... end, -- every other object it wrote
--     on_failed = function(id, message) ... end, -- optional, see below
--   }
--   include(plugin)                      -- the table is an actor spec
--   plugin.send { id = "1", operation = "read_file", args = { ... } }
--
-- A failed handler can answer the call by id. Otherwise the executor reports
-- the error and carries on with the next line.
local M = {}

function M.new(opts)
  local name = assert(opts.name, "json-lines-plugin: name is required")
  local on_ready = assert(opts.on_ready, "json-lines-plugin: on_ready is required")
  local on_line = assert(opts.on_line, "json-lines-plugin: on_line is required")
  local on_failed = opts.on_failed

  local function handle(value)
    if value.ready == true then on_ready() else on_line(value) end
  end

  local function receive(line)
    if not line:find("%S") then return end
    local value = nefor.json.decode(line)
    if type(value) ~= "table" then
      nefor.log.warn("json-lines-plugin: dropping a line that is not a JSON object",
        { plugin = name, line = line })
      return
    end
    local handled, err = pcall(handle, value)
    if handled then return end
    local id = type(value.id) == "string" and value.id or nil
    nefor.log.error("json-lines-plugin: handling a line failed; skipping it",
      { plugin = name, id = id, error = tostring(err) })
    if id and on_failed then return on_failed(id, tostring(err)) end
    error(err, 0)
  end

  local plugin = {
    name = name,
    command = opts.command,
    on_stdout = receive,
    receive_msg = opts.receive_msg or function() end,
  }

  -- Success means queued, not read by the process.
  function plugin.send(value)
    local line, err = nefor.json.encode(value)
    if not line then return nil, { code = "encoding_failed", message = err } end
    return plugin.child:write(line)
  end

  return plugin
end

-- A config that starts the program itself can use the client without an actor.
-- Pass the client's process callbacks through to the executor.
function M.start(client, options)
  local child, err = nefor.spawn {
    command = client.command, on_stdout = client.on_stdout,
    on_stderr = options.on_stderr, on_exit = options.on_exit,
  }
  if not child then return nil, err end
  client.child = child
  return client
end

return M
