-- Prepare the chosen frontend to observe the session before its first rows arrive.
local M = {}

-- An initial TUI prompt uses the same input as typed text, unless the lead
-- must queue it behind a replay. The CLI submits independently once ready.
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
  local cli_startup_failure, cli_process_exit, cli_interrupt
  local function fail_startup(message)
    if cli_startup_failure then return cli_startup_failure(message) end
    io.stderr:write("nefor: " .. message:gsub("%c", " ") .. "\n")
    io.stderr:flush()
    opts.shutdown.stop(1)
  end

  -- The headless CLI submits its one prompt once every process it needs is
  -- ready, prints the answer and exits after the journal has flushed.
  local request_id = opts.replacement_request_id
  if startup.frontend == "cli" then
    local cli_err
    request_id, cli_err, cli_startup_failure, cli_process_exit, cli_interrupt = require("libs.cli").start {
      resume_id = opts.resume_id, initial_session_id = startup.session_id, producer_id = sessions.producer_id(),
      is_ready = loop.is_ready,
      fail_request = loop.fail_request,
      interrupt_request = loop.interrupt_request,
      prompt = startup.prompt, format = startup.format, shutdown = opts.shutdown.stop,
      readiness = {
        required_plugins = opts.required_plugins,
        required_provider = opts.selected_provider,
        required_tools = opts.tool_readiness.required_tools,
        tool_gate = opts.tool_gate,
        tool_sources = opts.tool_readiness.tool_sources,
        timeout_ms = opts.timeout_ms,
        before_timeout = opts.instructions and opts.instructions.timeout,
      },
    }
    if cli_err then return nil, cli_err end
    if opts.channel then
      require("frontend.cli_interrupt").listen(opts.channel, cli_interrupt)
    end
  end

  if startup.frontend == "tui" and startup.session_id then
    request_id = request_id or ("startup-resume-" .. require("core.envelope").uuid_lite())
  end
  if opts.resume_id then
    loop.expect_startup_resume {
      session_id = startup.session_id, producer_id = sessions.producer_id(),
      resume_id = opts.resume_id, request_id = request_id,
    }
  end
  local frontend
  if startup.frontend == "tui" then
    -- What the screen shows while the session opens: a new session or the
    -- one being resumed, when the nefor program asked for one.
    local opening = (startup.session_id or opts.replacement_request_id) and {
      operation = startup.session_id and "resume" or "new", session_id = startup.session_id,
      request_id = request_id, startup = opts.replacement_request_id == nil,
    } or nil
    frontend = require("frontend.example_agent").new {
      model = require("frontend.model").new(opts.preferences, opening),
      open_link = require("runtime.open-link"),
      channel = opts.channel, sessions = sessions,
      provider_peers = opts.provider_peers, tool_gate = opts.tool_gate, inspector = opts.inspector,
      validate_import = opts.validate_import,
      when_terminal_projection_ready = opts.when_terminal_projection_ready,
      replacement = opts.replacement_request_id ~= nil,
      startup_mode = startup.mode or "safe",
      expected_opening = { session_id = startup.session_id, producer_id = sessions.producer_id(),
        resume_id = opts.resume_id, request_id = request_id },
      shutdown = opts.shutdown.stop,
    }
  end
  local function admit_first_input(session_id)
    local resuming = startup.session_id ~= nil
    if frontend and not session_id and not resuming and opts.replacement_request_id == nil then
      local message = "Could not open a new session"
      if opts.instructions then
        io.stderr:write("nefor: " .. message .. "\n")
        return opts.shutdown.stop(1)
      end
      return opts.stop_startup({ code = "private_session_open_failed", message = message }, 1)
    end
    if session_id and frontend then
      require("core.envelope").emit_as("nefor-tui", nil, require("nefor.chat_protocol").surface_ready {})
    end
    local first_prompt = session_id and frontend and startup.prompt
    if resuming and first_prompt then submit_initial_prompt(first_prompt, loop, true) end
    opts.apply_mode(startup, loop)
    if not resuming and first_prompt then submit_initial_prompt(first_prompt, loop, false) end
  end
  return {
    request_id = request_id, fail_startup = fail_startup, cli_process_exit = cli_process_exit,
    listen = frontend and frontend.start, prepare_import = frontend and frontend.prepare_import,
    admit_first_input = admit_first_input,
  }
end

return M
