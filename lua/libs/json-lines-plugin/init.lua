-- A plugin that speaks JSON lines, owned by one actor.
--
-- The plugin is a plain program that knows nothing about nefor: it reads one
-- JSON object per line on stdin and writes one per line on stdout. By the
-- repository's convention it writes `{"ready":true}` once it can take work.
-- This library carries those lines between the process and its owning actor,
-- and nothing else: the actor decides what reaches the bus, including whether
-- and when to announce the plugin as ready.
--
--   local plugin = require("libs.json-lines-plugin").new {
--     name = "git-worktree", command = { binary },
--     on_ready = function() ... end,     -- the plugin wrote {"ready":true}
--     on_line = function(value) ... end, -- every other object it wrote
--   }
--   plugin.send { id = "1", operation = "git_worktree_root", args = { ... } }
--   include(plugin)                      -- the table is an actor spec
local M = {}

function M.new(opts)
  local name = assert(opts.name, "json-lines-plugin: name is required")
  local on_ready = assert(opts.on_ready, "json-lines-plugin: on_ready is required")
  local on_line = assert(opts.on_line, "json-lines-plugin: on_line is required")

  local function receive(lines)
    for _, line in ipairs(lines) do
      if line:find("%S") then
        local ok, value = pcall(nefor.json.decode, line)
        if not ok or type(value) ~= "table" then
          nefor.log.warn("json-lines-plugin: dropping a line that is not a JSON object",
            { plugin = name, line = line:sub(1, 200) })
        elseif value.ready == true then
          on_ready()
        else
          on_line(value)
        end
      end
    end
  end

  -- Returns `delivered, fault, encoded`: `encoded` tells a value JSON cannot
  -- carry apart from a process that cannot take the line.
  local function send(value)
    local encoded, line = pcall(nefor.json.encode, value)
    if not encoded then return false, line, false end
    local delivered, fault = pcall(nefor.engine.deliver, name, line)
    return delivered, fault, true
  end

  return {
    name = name,
    command = opts.command,
    from_plugin_lines = receive,
    receive_msg = opts.receive_msg or function() end,
    send = send,
  }
end

return M
