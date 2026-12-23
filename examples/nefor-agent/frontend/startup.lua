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

-- `opts`:
--
--   agent            the actors (actors.lua)
--   settings         what is chosen (runtime/settings.lua)
--   launch           what was asked for (runtime/launch_arguments.lua)
--   saved_sessions   those a person can choose from
--   instructions     the start waits for Git, if this folder can have skills
--   shutdown         how nefor ends (runtime/shutdown.lua)
--   fail(message)    says why nefor can't go on, and ends it
function M.prepare(opts)
  local agent, settings, launch = opts.agent, opts.settings, opts.launch
  local resuming = launch.session_id ~= nil
  local exec = launch.frontend == "exec" and require("frontend.exec").new {
    loop = agent.loop, shutdown = opts.shutdown, instructions = opts.instructions,
    required_plugins = { agent.mag.name, agent.gate, agent.tools.git.name, agent.files },
    selected_provider = require("runtime.providers").follow_selection(not resuming and settings.provider or nil),
    tool_readiness = agent.tool_readiness,
    tool_gate = agent.gate, timeout_ms = settings.startup_timeout_ms,
  }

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
  local chat = require("frontend.terminal_chat").new(settings, opening, {
    saved_sessions = opts.saved_sessions, popup = launch.popup,
    usage_ids = require("runtime.providers").usage_ids(require("config.providers"), settings),
  })
  local provider_names = {}
  for _, provider in ipairs(agent.providers) do provider_names[provider.name] = true end
  local frontend = require("frontend.session").new {
    exec = exec, chat = chat, open_link = require("frontend.open_link"),
    channel = launch.channel, sessions = agent.sessions,
    provider_peers = provider_names, tool_gate = agent.gate, inspector = agent.inspector,
    validate_import = agent.validate_saved,
    when_terminal_projection_ready = agent.workflows.when_terminal_projection_ready,
    resuming = resuming,
    shutdown = opts.shutdown.stop,
  }

  local function admit_first_input(session_id)
    -- Why a session that was asked for couldn't be opened is said in the chat.
    if not session_id and not request_id then return opts.fail("Could not open a new session") end
    if session_id then
      require("core.envelope").emit_as("nefor-tui", nil, require("nefor.chat_protocol").surface_ready {})
    end
    require("core.envelope").emit_as("startup", agent.gate, require("nefor.tool_protocol").set_mode { mode = launch.mode })
    if session_id and launch.prompt then submit_initial_prompt(launch.prompt, agent.loop, resuming) end
  end

  return {
    request_id = request_id,
    process_exit = exec and function(name) exec.process_exit(name, opts.fail) end or nil,
    listen = function()
      frontend.start()
      if exec then exec.listen(opts.fail) end
    end,
    prepare_import = frontend.prepare_import,
    present = frontend.present,
    reject = frontend.reject,
    admit_first_input = admit_first_input,
  }
end

return M
