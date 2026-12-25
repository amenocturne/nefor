-- Build the frontend init.lua asked for, the terminal chat or `nefor exec`, and
-- the functions init.lua calls to let it listen, prepare a saved session and take
-- its first prompt. It listens before the first message of the session.
--
--   session.lua        what goes between the bus and the chat; opening and leaving
--   routes.lua         which messages the chat shows, by sender
--   inspector_feed.lua, retry_notice.lua    two kinds that need more than that
--   saved_session.lua  what is shown of a saved session
--   instruction_startup.lua    waits for the folder's instruction files first
--   actor.lua          runs the chat: messages in, screens and effects out
--   terminal_chat.lua  the chat itself, from chat/, as a terminal needs it
--   connector.lua, display.lua    the terminal, and what changed on screen
--   open_link.lua      a clicked link, in the browser
--   exec.lua           `nefor exec`, which has no terminal
local envelope = require("core.envelope")
local event = require("core.event")
local readiness = require("libs.startup-readiness")
local chat_protocol = require("nefor.chat_protocol")
local loop_protocol = require("nefor.agentic_loop_protocol")
local tool_protocol = require("nefor.tool_protocol")
local providers = require("runtime.providers")
local exec_frontend = require("frontend.exec")
local session = require("frontend.session")
local terminal_chat = require("frontend.terminal_chat")
local open_link = require("frontend.open_link")

local M = {}

-- How long a start may take before the person is told which programs it waits for. macOS
-- checks a program the first time it runs, and nothing can hurry that.
local NOTICE_AFTER_MS = 5000

-- An initial TUI prompt uses the same input as typed text, unless the lead
-- must queue it behind a replay. Exec sends its first prompt over the channel.
local function submit_initial_prompt(text, loop, resuming)
  local submission_id = "request-" .. envelope.uuid_lite()
  if resuming then
    loop.submit(text, { submission_id = submission_id })
  else
    envelope.emit_as("startup", nil, chat_protocol.submitted {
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
--   shutdown         how nefor ends (runtime/shutdown.lua)
function M.prepare(opts)
  local agent, settings, launch = opts.agent, opts.settings, opts.launch
  local resuming = launch.session_id ~= nil
  local required_plugins = { agent.mag.name, agent.gate, agent.tools.git.name, agent.files }
  local selected_provider = providers.follow_selection(not resuming and settings.provider or nil)
  local exec = launch.frontend == "exec" and exec_frontend.new {
    loop = agent.loop, shutdown = opts.shutdown,
    required_plugins = required_plugins, selected_provider = selected_provider,
    tool_readiness = agent.tool_readiness,
    tool_gate = agent.gate, notice_after_ms = NOTICE_AFTER_MS,
  }

  -- Names this opening in what the recorder and the chat say about it.
  local request_id = launch.request_id
  if resuming then
    request_id = request_id or ("startup-resume-" .. envelope.uuid_lite())
  end
  -- What the screen shows while the session opens: a new session or the
  -- one being resumed, when the nefor program asked for one.
  local opening = request_id and {
    operation = resuming and "resume" or "new", session_id = launch.session_id,
    request_id = request_id, startup = launch.request_id == nil,
  } or nil
  local chat = terminal_chat.new(settings, opening, {
    saved_sessions = opts.saved_sessions, popup = launch.popup,
    usage_ids = providers.usage_ids(require("config.providers"), settings),
  })
  local provider_names = {}
  for _, provider in ipairs(agent.providers) do provider_names[provider.name] = true end
  local frontend = session.new {
    exec = exec, chat = chat, open_link = open_link,
    channel = launch.channel, sessions = agent.sessions,
    provider_peers = provider_names, tool_gate = agent.gate,
    validate_import = agent.validate_saved,
    when_terminal_projection_ready = agent.workflows.when_terminal_projection_ready,
    resuming = resuming,
    shutdown = opts.shutdown.stop,
  }

  -- Say why nefor can't go on, and end it. The chat says it once the screen is gone.
  local function fail(message)
    if not exec then return frontend.fail(message) end
    io.stderr:write("nefor: ", message, "\n")
    io.stderr:flush()
    opts.shutdown.stop(1)
  end

  -- A saved session names its provider, and this config may not start that one. A person can
  -- choose another model in the chat; a script would wait forever.
  local function check_provider(entry)
    local provider = event.decode(entry).body.provider
    if provider_names[provider] then return end
    fail(("The session uses the provider %q, which this config doesn't start. Choose another model with --model")
      :format(provider))
  end

  local function admit_first_input(session_id)
    -- Why a session that was asked for couldn't be opened is said in the chat.
    if not session_id and not request_id then return fail("Could not open a new session") end
    if session_id then
      envelope.emit_as("nefor-tui", nil, chat_protocol.surface_ready {})
    end
    envelope.emit_as("startup", agent.gate, tool_protocol.set_mode { mode = launch.mode })
    if session_id and launch.prompt then submit_initial_prompt(launch.prompt, agent.loop, resuming) end
  end

  -- The chat can be used before every program is there; what needs one of them waits.
  local starting
  local function listen()
    frontend.start()
    if exec then
      nefor.bus.on_event(loop_protocol.model_in_use.kind, check_provider)
      return exec.listen()
    end
    starting = readiness.wait {
      required_plugins = required_plugins, required_provider = selected_provider,
      notice_after_ms = NOTICE_AFTER_MS, on_waiting = frontend.waiting_for,
    }
  end

  return {
    request_id = request_id,
    -- Whether the frontend has decided what follows.
    process_exit = function(name, reason)
      if not exec then return starting.forget(name) end
      exec.process_exit(name, reason, fail)
      return true
    end,
    fail = fail,
    listen = listen,
    prepare_import = frontend.prepare_import,
    admit_first_input = admit_first_input,
  }
end

return M
