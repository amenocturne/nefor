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

function M.prepare(opts)
  local startup, sessions, loop = opts.startup, opts.sessions, opts.loop
  local exec = startup.frontend == "exec" and require("frontend.exec").new(opts)
  local function fail_startup(message)
    io.stderr:write("nefor: " .. message:gsub("%c", " ") .. "\n")
    io.stderr:flush()
    opts.shutdown.stop(1)
  end

  local request_id = opts.replacement_request_id
  if startup.session_id then
    request_id = request_id or ("startup-resume-" .. require("core.envelope").uuid_lite())
  end
  if opts.resume_id then
    loop.expect_startup_resume {
      session_id = startup.session_id, producer_id = sessions.producer_id(),
      resume_id = opts.resume_id, request_id = request_id,
    }
  end
  -- What the screen shows while the session opens: a new session or the
  -- one being resumed, when the nefor program asked for one.
  local opening = (startup.session_id or opts.replacement_request_id) and {
    operation = startup.session_id and "resume" or "new", session_id = startup.session_id,
    request_id = request_id, startup = opts.replacement_request_id == nil,
  } or nil
  local frontend = require("frontend.session").new {
    exec = exec, chat = require("frontend.terminal_chat").new(opts.preferences, opening, opts.saved_sessions),
    open_link = require("runtime.open-link"),
    channel = opts.channel, sessions = sessions,
    provider_peers = opts.provider_peers, tool_gate = opts.tool_gate, inspector = opts.inspector,
    validate_import = opts.validate_import,
    when_terminal_projection_ready = opts.when_terminal_projection_ready,
    resuming = startup.session_id ~= nil,
    shutdown = opts.shutdown.stop,
  }
  local function admit_first_input(session_id)
    local resuming = startup.session_id ~= nil
    if not session_id and not resuming and opts.replacement_request_id == nil then
      local message = "Could not open a new session"
      if opts.instructions then
        io.stderr:write("nefor: " .. message .. "\n")
        return opts.shutdown.stop(1)
      end
      return opts.stop_startup({ code = "private_session_open_failed", message = message }, 1)
    end
    if session_id then
      require("core.envelope").emit_as("nefor-tui", nil, require("nefor.chat_protocol").surface_ready {})
    end
    local first_prompt = session_id and startup.prompt
    opts.apply_mode(startup, loop)
    if first_prompt then submit_initial_prompt(first_prompt, loop, resuming) end
  end
  return {
    request_id = request_id, fail_startup = fail_startup,
    cli_process_exit = exec and function(peer) exec.process_exit(peer, fail_startup) end,
    listen = function()
      frontend.start()
      if exec then exec.listen(fail_startup) end
    end,
    prepare_import = frontend.prepare_import,
    admit_first_input = admit_first_input,
  }
end

return M
