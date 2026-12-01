-- A noninteractive frontend over the shared session and request lifecycle.
-- It never interprets tool names, graph activity, or turn terminals as completion.
local agentic_loop_protocol = require("nefor.agentic_loop_protocol")
local engine_protocol = require("nefor.engine_protocol")
local actor_protocol = require("nefor.actor_protocol")
local approval_protocol = require("nefor.approval_protocol")
local chat_protocol = require("nefor.chat_protocol")
local session_protocol = require("nefor.session_protocol")
local json_decode = require("core.json_decode")
local M = {}
local function stderr(text) io.stderr:write(text); io.stderr:flush() end
local function stdout(text) io.stdout:write(text); io.stdout:flush() end

function M.start(opts)
  if type(opts) ~= "table" or type(opts.readiness) ~= "table" then
    return nil, { code = "invalid_cli_config", message = "cli.start requires readiness" }
  end
  local is_ready, fail_request, interrupt_request = opts.is_ready, opts.fail_request, opts.interrupt_request
  if type(is_ready) ~= "function" or type(fail_request) ~= "function" or type(interrupt_request) ~= "function" then
    return nil, { code = "invalid_cli_config", message = "cli.start requires request lifecycle callbacks" }
  end
  local initial_session_id = opts.initial_session_id
  if initial_session_id ~= nil and (type(initial_session_id) ~= "string" or initial_session_id == "") then
    return nil, { code = "invalid_cli_config", message = "initial_session_id must be a non-empty string" }
  end
  local format = opts.format or "text"
  if type(opts.prompt) ~= "string" or not opts.prompt:find("%S")
      or (format ~= "text" and format ~= "json") then
    return nil, { code = "invalid_startup_arguments", message = "CLI requires a nonempty --prompt and --format text|json" }
  end
  local envelope = require("core.envelope")
  local history = require("libs.sessions.replay").reader()
  local request_id = "request-" .. envelope.uuid_lite()
  local phase = "starting"
  local session_id, result
  local resume_id = opts.resume_id
  local settlement_requested = false

  local function required_plugin(name)
    local plugins = opts.readiness.required_plugins
    if type(plugins) == "function" then plugins = plugins() end
    for _, plugin in ipairs(plugins or {}) do
      if plugin == name then return true end
    end
    local provider = opts.readiness.required_provider
    if type(provider) == "function" then provider = provider() end
    return provider == name
  end

  local function finish(outcome)
    if phase == "finished" then return end
    phase = "finished"
    outcome.session_id = outcome.session_id or session_id
    outcome.request_id = request_id
    outcome.answer = outcome.answer or ""
    if outcome.error then
      stderr("nefor: " .. tostring(outcome.error.message or outcome.error.code or "request failed") .. "\n")
    end
    if format == "json" then
      stdout(nefor.json.encode(outcome) .. "\n")
    elseif outcome.status == "success" then
      stdout(outcome.answer .. "\n")
    end
    local code = outcome.status == "success" and 0 or (outcome.status == "interrupted" and 130 or 1)
    nefor.engine.shutdown { code = code, reason = "CLI request " .. outcome.status, grace_ms = 2000 }
  end

  local function flush(outcome)
    result = outcome
    phase = "flushing"
    local admitted, err = envelope.checked_emit_as("cli", nil,
      session_protocol.flush_requested { request_id = request_id })
    if not admitted then
      result.status = "error"
      result.error = { code = "session_failure",
        message = "Session flush request was not published: " .. tostring(err) }
      finish(result)
    end
  end

  local function fail(code, message)
    local err = { code = code, message = tostring(message) }
    if phase == "flushing" then
      if code ~= "session_failure" then return end
      result.status = "error"
      result.error = err
      finish(result)
    elseif phase == "submitted" then
      if settlement_requested then return end
      settlement_requested = true
      fail_request(request_id, err)
    elseif phase ~= "flushing" then
      flush { status = "error", error = err }
    end
  end

  local function interrupt()
    if phase == "submitted" then
      if settlement_requested then return end
      settlement_requested = true
      interrupt_request(request_id)
    elseif phase ~= "flushing" then
      finish { status = "interrupted", error = {
        code = "interrupted", message = "Request interrupted by runtime signal",
      } }
    end
  end

  nefor.bus.on_event("*", function(entry)
    if phase == "finished" or (entry.origin == "step" and entry.target ~= nil) then return end
    local ok, env = pcall(json_decode.owned, entry.payload or "")
    local body = ok and type(env) == "table" and env.body
    if type(body) ~= "table" or history(body.kind, body) then return end
    local kind = body.kind
    if kind == actor_protocol.handler_failed.kind then
      stderr("nefor: Lua actor failed: " .. body.actor .. ": " .. body.message .. "\n")
    elseif kind == session_protocol.session_start.kind and body.from_resume then
      resume_id = body.resume_id
    elseif kind == session_protocol.session_start.kind or kind == session_protocol.resume_ended.kind then
      if kind == session_protocol.resume_ended.kind
          and (resume_id == nil or body.resume_id ~= resume_id) then return end
      resume_id = nil
      if session_id ~= body.session_id then
        session_id = body.session_id
        stderr("session_id: " .. tostring(session_id) .. "\n")
      end
    elseif kind == engine_protocol.interrupt_requested.kind then
      interrupt()
    elseif kind == engine_protocol.plugin_process_terminated.kind and required_plugin(body.plugin) then
      fail("plugin_terminated", "Required runtime process terminated: " .. tostring(body.plugin))
    elseif kind == session_protocol.transition_failed.kind and body.request_id == request_id then
      if phase == "starting" and session_id == nil and body.before_activation == true then
        -- An opening rejected before activation has no transcript to flush.
        finish { status = "error", error = { code = "session_failure", message = body.message } }
      else
        fail("session_failure", body.message)
      end
    elseif kind == session_protocol.persistence_failed.kind
        and (phase ~= "flushing" or body.request_id == request_id) then
      fail("session_failure", body.message)
    elseif phase == "submitted" and kind == approval_protocol.permission_requested.kind then
      envelope.emit_as("cli", nil, approval_protocol.permission_decided {
        id = body.id, decision = "deny",
        reason = "Noninteractive frontend requires explicit approval",
      })
      fail("approval_required", "Tool requires interactive approval; no approval was granted")
    elseif phase == "submitted" and kind == agentic_loop_protocol.request_completed.kind and body.request_id == request_id then
      flush { session_id = body.session_id, request_id = request_id,
        status = body.status, answer = body.answer or "", error = body.error }
    elseif phase == "flushing" and kind == session_protocol.flush_done.kind and body.request_id == request_id then
      if body.error then result.status = "error"; result.error = body.error end
      finish(result)
    elseif kind == chat_protocol.error_appended.kind and phase == "starting" then
      fail("startup_failure", body.message or body.title)
    end
  end)

  if nefor.events and nefor.events.on then
    nefor.events.on("shutdown", function()
      if phase == "submitted" then interrupt_request(request_id) end
    end)
  end

  local readiness = {}
  for k, v in pairs(opts.readiness) do readiness[k] = v end
  readiness.is_ready = function()
    return resume_id == nil and session_id ~= nil and is_ready()
  end
  readiness.on_ready = function()
    if phase ~= "starting" then return end
    phase = "submitted"
    envelope.emit_as("cli", nil, chat_protocol.submitted {
      text = opts.prompt, submission_id = request_id,
    })
  end
  readiness.on_error = function(message) fail("startup_failure", message) end
  require("libs.startup-readiness").wait(readiness)
  -- Supports a frontend attached after synchronous session initialization.
  if initial_session_id and not session_id then
    session_id = initial_session_id
    stderr("session_id: " .. tostring(session_id) .. "\n")
  end
  return request_id
end

return M
