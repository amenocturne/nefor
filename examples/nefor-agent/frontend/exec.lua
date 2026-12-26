-- `nefor exec`: the chat without a terminal. The nefor program sends prompts and
-- controls as messages and prints what comes back.
--
--   opening ── the session and its programs are ready ──> running
--   opening ── told to stop ──> flushing
--   running ── told to stop, once every prompt is answered ──> settling
--   settling ──> flushing ── the session is written ──> receipt ──> closed
--
-- A prompt is answered when the lead has read it, and then has nothing more to do: no turn
-- runs, and no workflow that it started. The answer is the last thing it said. If one of the
-- turns since then couldn't finish, the prompt has failed, also when the lead went on after
-- that. A workflow that fails is for the lead to judge.
--
-- When something of nefor itself crashes, a program it can't do without or the Lua code of the
-- config, it ends at once: whatever waits for that part would wait forever, and nobody is there to
-- see it.
--
-- The end says whether anything failed since the beginning.
local chat = require("nefor.chat_protocol")
local conversation = require("nefor.conversation_protocol")
local lead = require("nefor.lead_protocol")
local provider = require("nefor.provider_protocol")
local M = {}

local INTERRUPTED = { code = "interrupted", message = "The turn was interrupted" }

function M.new(opts)
  local phase = "opening"
  local prompts = {} -- unanswered IDs in submission order
  local state = {}   -- "sent", and "read" once the lead has it
  local send, publish, snapshot, flush, session_id

  -- What is known of the lead.
  local conversation_id
  local turn_runs = false
  local stopping = false  -- the turn that runs was told to stop
  local workflows = 0     -- how many of its workflows ran when its last turn ended
  local answer = ""       -- the last one
  local has_ended = false -- its graph has. Every prompt gets the reason then
  local failure           -- why a turn couldn't finish: the first since the last answer
  local has_failed = false -- whether a turn, the lead or a program has, ever

  -- === Answering prompts ===

  local function drain()
    if phase == "settling" and not next(prompts) then
      phase = "flushing"
      flush()
    end
  end

  -- `error` is why there is no good answer.
  local function finish(which, status, error)
    local ids, waiting = {}, {}
    for _, id in ipairs(prompts) do
      if state[id] == which then
        ids[#ids + 1], state[id] = id, nil
      else
        waiting[#waiting + 1] = id
      end
    end
    prompts = waiting
    if #ids > 0 then
      send { type = "turn_finished", request_ids = ids, session_id = session_id, status = status,
        answer = which == "read" and (status == "success" or answer ~= "") and answer or nil, error = error }
    end
    if which ~= "sent" then answer = "" end
    drain()
  end

  -- Unread prompts share the reason for stopping, never the lead's last answer.
  local function finish_all(status, error)
    finish("sent", status, error)
    finish("read", status, error)
  end

  local function finish_if_done()
    if turn_runs or workflows > 0 then return end
    local error = failure
    failure = nil
    finish("read", error and "error" or "success", error)
  end

  -- The end of a workflow begins no turn after that. What the lead hasn't read, it never will.
  local function interrupt()
    if turn_runs then
      stopping = true
      finish("sent", "interrupted", INTERRUPTED)
    else
      finish_all("interrupted", INTERRUPTED)
    end
  end

  -- === What the lead does ===

  local function read(message)
    if message.conversation_id ~= conversation_id then return end
    for _, said in ipairs(message.messages) do
      for _, id in ipairs(said.submission_ids or {}) do
        if state[id] then state[id] = "read" end
      end
    end
  end

  -- What went wrong beside the turns. A turn's own error arrives as its outcome.
  local function report_error(title, message)
    send { type = "error", title = title, message = message }
  end

  local on = {
    [lead.model_in_use.kind] = function(body) conversation_id = body.conversation_id end,
    [conversation.added.kind] = read,
    [provider.generate.kind] = read,

    [provider.event.kind] = function(body)
      if body.conversation_id == conversation_id and body.event == "completed" then answer = body.message.content end
    end,

    [conversation.turn_started.kind] = function(body)
      if body.conversation_id == conversation_id then turn_runs, stopping = true, false end
    end,

    [conversation.turn_ended.kind] = function(body)
      if body.conversation_id ~= conversation_id then return end
      turn_runs, workflows = false, body.running_workflows
      if stopping or body.how == "Cancelled" then return finish("read", "interrupted", INTERRUPTED) end
      if body.how == "Failed" then failure, has_failed = failure or body.error, true end
      finish_if_done()
    end,

    [lead.ended.kind] = function(body)
      has_ended, has_failed = true, true
      if phase == "opening" then report_error("The lead has ended", body.message) end
      finish_all("error", { code = "lead_ended", message = body.message })
    end,

    [chat.error_appended.kind] = function(body) report_error(body.title, body.message) end,
  }

  -- Everything that the chat gets, too.
  local function observe(body)
    if on[body.kind] then on[body.kind](body) end
  end

  -- === What the nefor program asks for ===

  local function flushed()
    if phase ~= "flushing" then return end
    phase = "receipt"
    send { type = "flushed", has_failed = has_failed }
  end

  local function receive(frame, dispatch)
    if frame.type == "flush_received" and phase == "receipt" then
      phase = "closed"
      opts.shutdown.stop(0)
    elseif frame.type == "shutdown" and phase == "opening" then
      -- Nothing was asked yet. Without a session there is nothing to write either.
      phase = "flushing"
      if session_id then flush() else flushed() end
    elseif phase ~= "running" then
      return
    elseif frame.type == "shutdown" then
      phase = "settling"
      publish(chat.interrupt_all {})
      interrupt()
    elseif frame.type == "attach" then
      send { type = "projection", session_id = session_id, state = snapshot() }
    elseif frame.type == "control" then
      local control, id = frame.control, frame.request_id
      if control.type == "prompt" then
        prompts[#prompts + 1], state[id] = id, "sent"
        publish(chat.submitted { submission_id = id, text = control.text })
      elseif control.type == "steer" then
        publish(chat.nudged { text = control.text })
      elseif control.type == "cancel" then
        publish(chat.cancel_requested {})
        interrupt()
      elseif control.type == "compact" or control.type == "usage" then
        -- The command opens the entry or popup that receives the reply.
        dispatch({ kind = "input.submit", value = "/" .. control.type }, true)
      end
    end
  end

  -- === Beginning and ending ===

  -- Say why nefor can't go on, and end it.
  local function fail(message)
    io.stderr:write("nefor: ", message, "\n")
    io.stderr:flush()
    opts.shutdown.stop(1)
  end

  local function bind(write, emit, view, request_flush)
    send, publish, snapshot, flush = write, emit, view, request_flush
  end

  local function opened(id) session_id = id end
  local function ready()
    if phase ~= "opening" then return end
    phase = "running"
    send { type = "ready", session_id = session_id }
  end
  local told = false
  local function waiting(names)
    if told then return end
    told = true
    io.stderr:write("nefor: waiting for ", table.concat(names, ", "), " to start\n")
    io.stderr:flush()
  end
  local function listen()
    require("libs.startup-readiness").wait {
      required_plugins = opts.required_plugins, required_provider = opts.selected_provider,
      required_tools = opts.tool_readiness.required_tools, tool_sources = opts.tool_readiness.tool_sources,
      tool_gate = opts.tool_gate, notice_after_ms = opts.notice_after_ms, on_waiting = waiting,
      -- A saved session says which provider it needs once the lead's graph runs.
      is_ready = function() return session_id ~= nil and (opts.selected_provider() ~= nil or has_ended) end,
      on_ready = ready,
    }
  end

  local function crashed(code, message)
    if phase == "closed" then return end
    phase = "closed"
    if not next(prompts) then return fail(message) end
    finish_all("error", { code = code, message = message })
    opts.shutdown.stop(1)
  end

  local function process_exit(peer, reason)
    local required = peer == opts.selected_provider()
    for _, name in ipairs(opts.required_plugins) do
      if peer == name then required = true end
    end
    has_failed = true
    if required then crashed("plugin_terminated", reason) end
  end
  return { fail = fail, receive = receive, observe = observe, bind = bind, opened = opened,
    flushed = flushed, listen = listen, crashed = crashed, process_exit = process_exit }
end

return M
