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
--     on_failed = function(id, message) ... end, -- optional, see below
--   }
--   plugin.send { id = "1", operation = "git_worktree_root", args = { ... } }
--   include(plugin)                      -- the table is an actor spec
--
-- Each line is handled on its own: when `on_ready` or `on_line` raises, that
-- line is logged and skipped and the rest of the batch is still handled. When
-- the failed line carries a string `id`, `on_failed(id, message)` lets the
-- owner answer that call with an error, so its caller does not wait forever.
-- A failure nobody was answered about is raised after the batch, so the
-- executor shows it like any other raised callback.
local M = {}

function M.new(opts)
  local name = assert(opts.name, "json-lines-plugin: name is required")
  local on_ready = assert(opts.on_ready, "json-lines-plugin: on_ready is required")
  local on_line = assert(opts.on_line, "json-lines-plugin: on_line is required")
  local on_failed = opts.on_failed

  local function handle(value)
    if value.ready == true then on_ready() else on_line(value) end
  end

  local function receive(lines)
    local unanswered
    for _, line in ipairs(lines) do
      if line:find("%S") then
        local ok, value = pcall(nefor.json.decode, line)
        if not ok or type(value) ~= "table" then
          nefor.log.warn("json-lines-plugin: dropping a line that is not a JSON object",
            { plugin = name, line = line:sub(1, 200) })
        else
          local handled, err = pcall(handle, value)
          if not handled then
            local id = type(value.id) == "string" and value.id or nil
            nefor.log.error("json-lines-plugin: handling a line failed; skipping it",
              { plugin = name, id = id, error = tostring(err) })
            if id and on_failed then
              local answered, answer_err = pcall(on_failed, id, tostring(err))
              if not answered then
                nefor.log.error("json-lines-plugin: answering a failed line failed",
                  { plugin = name, id = id, error = tostring(answer_err) })
                unanswered = unanswered or answer_err
              end
            else
              unanswered = unanswered or err
            end
          end
        end
      end
    end
    if unanswered then error(unanswered, 0) end
  end

  -- Success means queued, not read by the process.
  local function send(value)
    local encoded, line = pcall(nefor.json.encode, value)
    if not encoded then return nil, { code = "encoding_failed", message = tostring(line) } end
    return nefor.engine.deliver(name, line)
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
