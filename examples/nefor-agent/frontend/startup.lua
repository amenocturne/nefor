-- Build the frontend init.lua asked for, the terminal chat or `nefor exec`, and
-- the functions init.lua calls to let it listen, show a saved session and take
-- its first prompt. It listens before the first message of the session.
--
--   session.lua        what goes between the bus and the chat; opening and leaving
--   routes.lua         which messages the chat shows, by sender
--   inspector_feed.lua, retry_notice.lua    two kinds that need more than that
--   saved_session.lua, recorded_notices.lua    what is shown of a saved session
--   instruction_startup.lua    waits for the folder's instruction files first
--   actor.lua          runs the chat: messages in, screens and effects out
--   terminal_chat.lua  the chat itself, from chat/, as a terminal needs it
--   connector.lua, display.lua    the terminal, and what changed on screen
--   open_link.lua      a clicked link, in the browser
--   exec.lua           `nefor exec`, which has no terminal
local M = {}

-- An initial TUI prompt uses the same input as typed text, unless the lead
-- must queue it behind a replay. Exec sends its first prompt over the channel.
local function submit_initial_prompt(text, loop, resuming)
  local envelope = require("core.envelope")
  local submission_id = "request-" .. envelope.uuid_lite()
  if resuming then
    loop.submit(text, { submission_id = submission_id })
  else
    envelope.emit_as("startup", nil, require("nefor.chat_protocol").submitted {
      text = text, submission_id = submission_id,
    })
  end
end

-- `opts`, besides what the frontends themselves need: `launch`, what was asked for
-- (runtime/launch_arguments.lua), and `fail(message)`, which says why nefor can't go on.
function M.prepare(opts)
  local launch, loop = opts.launch, opts.loop
  local resuming = launch.session_id ~= nil
  local exec = launch.frontend == "exec" and require("frontend.exec").new(opts)

  -- Names this opening in what the recorder and the chat say about it.
  local request_id = launch.request_id
  if resuming then
    request_id = request_id or ("startup-resume-" .. require("core.envelope").uuid_lite())
  end
  -- What the screen shows while the session opens: a new session or the
  -- one being resumed, when the nefor program asked for one.
  local opening = request_id and {
    operation = resuming and "resume" or "new", session_id = launch.session_id,
    request_id = request_id, startup = launch.request_id == nil,
  } or nil
  local frontend = require("frontend.session").new {
    exec = exec, chat = require("frontend.terminal_chat").new(opts.settings, opening, opts.saved_sessions),
    open_link = require("frontend.open_link"),
    channel = launch.channel, sessions = opts.sessions,
    provider_peers = opts.provider_peers, tool_gate = opts.tool_gate, inspector = opts.inspector,
    validate_import = opts.validate_import,
    when_terminal_projection_ready = opts.when_terminal_projection_ready,
    resuming = resuming,
    shutdown = opts.shutdown.stop,
  }

  local function admit_first_input(session_id)
    -- Why a session that was asked for couldn't be opened is said in the chat.
    if not session_id and not request_id then return opts.fail("Could not open a new session") end
    if session_id then
      require("core.envelope").emit_as("nefor-tui", nil, require("nefor.chat_protocol").surface_ready {})
    end
    require("core.envelope").emit(opts.tool_gate, require("nefor.tool_protocol").set_mode { mode = launch.mode })
    if session_id and launch.prompt then submit_initial_prompt(launch.prompt, loop, resuming) end
  end

  return {
    request_id = request_id,
    process_exit = exec and function(name) exec.process_exit(name, opts.fail) end or nil,
    listen = function()
      frontend.start()
      if exec then exec.listen(opts.fail) end
    end,
    prepare_import = frontend.prepare_import,
    admit_first_input = admit_first_input,
  }
end

return M
