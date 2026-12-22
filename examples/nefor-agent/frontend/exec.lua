-- `nefor exec`: the chat without a terminal. The nefor program sends prompts and
-- controls as messages and prints what comes back.
--
--   opening ── the session and its provider are ready ──> running
--   running ── told to stop, once every request is answered ──> settling
--   settling ──> flushing ── the session is written ──> receipt ──> closed
--
-- `pending` holds the requests without an answer. `failed` waits for them too,
-- after a process the lead needs has stopped.
local chat = require("nefor.chat_protocol")
local loop = require("nefor.agentic_loop_protocol")
local actor = require("nefor.actor_protocol")
local M = {}

function M.new(opts)
  local phase, pending = "opening", {}
  local send, publish, snapshot, flush, session_id
  local function interrupt()
    for id in pairs(pending) do
      if not opts.loop.request_is_failing(id) then opts.loop.interrupt_request(id) end
    end
    -- A graceful interrupt alone can start another provider round.
    if next(pending) then opts.loop.cancel() end
  end

  local function drain()
    if phase == "failed" and not next(pending) then
      phase = "closed"
      return opts.shutdown.stop(1)
    end
    if phase == "settling" and not next(pending) then
      phase = "flushing"
      flush()
    end
  end

  local function receive(frame, dispatch)
    if frame.type == "flush_received" and phase == "receipt" then
      phase = "closed"
      opts.shutdown.stop(0)
    elseif frame.type == "shutdown" and phase == "opening" then
      phase = "stop_on_open"
    elseif phase ~= "running" then
      return
    elseif frame.type == "shutdown" then
      phase = "settling"
      interrupt()
      publish(chat.interrupt_all {})
      drain()
    elseif frame.type == "attach" then
      send { type = "projection", session_id = session_id, state = snapshot() }
    elseif frame.type == "control" then
      local control, id = frame.control, frame.request_id
      if control.type == "prompt" then
        pending[id] = true
        publish(chat.submitted { submission_id = id, text = control.text })
      elseif control.type == "steer" then
        publish(chat.nudged { text = control.text })
      elseif control.type == "cancel" then
        publish(chat.cancel_requested {})
      elseif control.type == "compact" or control.type == "usage" then
        -- The command opens the entry or popup that receives the reply.
        dispatch({ kind = "input.submit", value = "/" .. control.type }, true)
      end
    end
  end

  -- What the chat shows as an error and no turn will report: a turn's own
  -- error arrives as its outcome, but nothing else tells a script why the
  -- session cannot open or what went wrong beside its turns.
  local function report_error(title, message)
    send { type = "error", title = title, message = message }
  end

  local function observe(body)
    if body.kind == chat.error_appended.kind then
      if body.non_terminal or phase == "opening" then report_error(body.title, body.message) end
      return
    elseif body.kind == actor.handler_failed.kind then
      return report_error("Lua error", body.message)
    end
    if body.kind ~= loop.request_completed.kind or not pending[body.request_id]
        or body.session_id ~= session_id then return end
    pending[body.request_id] = nil
    local outcome = { type = "turn_finished", request_id = body.request_id,
      session_id = session_id, status = body.status }
    if body.status == "success" or (type(body.answer) == "string" and body.answer ~= "") then
      outcome.answer = body.answer
    end
    if body.status ~= "success" then outcome.error = body.error or { message = body.status } end
    send(outcome)
    drain()
  end

  local function bind(write, emit, view, request_flush)
    send, publish, snapshot, flush = write, emit, view, request_flush
  end

  local function opened(id) session_id = id end
  local function ready()
    local stopping = phase == "stop_on_open"
    phase = "running"
    send { type = "ready", session_id = session_id }
    if stopping then receive { type = "shutdown" } end
  end
  local function flushed()
    if phase ~= "flushing" then return end
    phase = "receipt"
    send { type = "flushed" }
  end
  local function listen(fail)
    require("libs.startup-readiness").wait {
      required_plugins = opts.required_plugins, required_provider = opts.selected_provider,
      required_tools = opts.tool_readiness.required_tools, tool_sources = opts.tool_readiness.tool_sources,
      tool_gate = opts.tool_gate, timeout_ms = opts.timeout_ms,
      before_timeout = opts.instructions and opts.instructions.timeout,
      is_ready = function() return session_id ~= nil and opts.loop.is_ready() end,
      on_ready = ready, on_error = fail,
    }
  end
  local function process_exit(peer, fail)
    local required = peer == opts.selected_provider()
    for _, name in ipairs(opts.required_plugins) do
      if peer == name then required = true end
    end
    if not required or phase == "closed" then return end
    local message = "Required runtime process terminated: " .. peer
    if not next(pending) then return fail(message) end
    phase = "failed"
    for id in pairs(pending) do
      if not opts.loop.request_is_failing(id) then
        opts.loop.fail_request(id, { code = "plugin_terminated", message = message })
      end
    end
  end
  return { interrupt = interrupt, receive = receive, observe = observe, bind = bind, opened = opened,
    flushed = flushed, listen = listen, process_exit = process_exit }
end

return M
