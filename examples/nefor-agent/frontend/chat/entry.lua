local error_value = require("nefor.error")

local M = {}

local version = 0
local local_identity = 0

local function next_v()
  version = version + 1
  return version
end

local function next_local_id()
  local_identity = local_identity + 1
  return "chat-local-entry-" .. tostring(local_identity)
end

local function copy(entry)
  local t = {}
  for k, v in pairs(entry) do t[k] = v end
  t.v = next_v()
  return t
end


function M.next_submission_id()
  return next_local_id()
end

function M.user(text, submission_id)
  local v = next_v()
  local local_id = next_local_id()
  return {
    role = "user", kind = "text", text = text,
    local_id = local_id, submission_ids = { submission_id or local_id }, v = v,
  }
end

function M.system(text)
  local v = next_v()
  return { role = "system", kind = "text", text = text, v = v }
end

function M.error(title, message, retryable)
  local v = next_v()
  return {
    role = "system",
    kind = "error",
    title = title,
    message = message,
    retryable = retryable == true,
    v = v,
  }
end

function M.assistant_stream()
  local v = next_v()
  return { role = "assistant", kind = "stream", text = "", streaming = true, v = v }
end

function M.tool_call(id, name, arguments, display, turn_id, raw_number)
  local v = next_v()
  return {
    role = "tool", kind = "tool_call",
    id = id, turn_id = turn_id,
    name = name, arguments = arguments, display = display,
    raw_number = raw_number,
    v = v,
  }
end

function M.graph_result(run_id, status, nodes, err, duration_ms, run_name,
    invocation_label, invocation_kind)
  local v = next_v()
  return {
    role = "graph", kind = "graph_result",
    run_id = run_id, status = status, nodes = nodes,
    error = err, duration_ms = duration_ms,
    run_name = run_name, invocation_label = invocation_label,
    invocation_kind = invocation_kind,
    v = v,
  }
end

function M.agents_md(path, dir, text, notice_id)
  local v = next_v()
  return {
    kind = "agents_md", role = "system",
    path = path, dir = dir, text = text, notice_id = notice_id,
    v = v,
  }
end

-- Failures carry structured errors ({code, message, detail}) or plain text.
local function compaction_error_text(value)
  if type(value) == "string" then return value end
  if type(value) ~= "table" then return "Context compaction failed." end
  local err = error_value.normalize(value, "context_compaction_failed", "Context compaction failed.")
  local detail = err.detail
  if type(detail) == "table" and next(detail) == nil then detail = nil end
  return error_value.display({ code = err.code, message = err.message, detail = detail })
end

-- `status` is "pending", "complete", "failed" or "interrupted". The id of the
-- /compact that asked for it is known only when the person asked.
function M.compaction(status, compaction, submission_id)
  local summary
  if status == "complete" then summary = "Context compacted."
  elseif status ~= "pending" then summary = compaction_error_text(compaction.error) end
  return {
    kind = "compaction", role = "system",
    submission_id = submission_id,
    request_id = compaction.request_id,
    provider = compaction.provider,
    model = compaction.model,
    strategy = compaction.strategy,
    trigger = compaction.trigger,
    status = status,
    display_summary = summary,
    model_context_artifact = compaction.model_context_artifact,
    metadata = compaction.metadata,
    v = next_v(),
  }
end

-- mutations (copy-on-write, never mutate input)

function M.append_text(entry, delta)
  local new = copy(entry)
  new.text = (entry.text or "") .. delta
  return new
end

function M.set_text(entry, text)
  local new = copy(entry)
  new.text = text
  return new
end

function M.set_model(entry, model)
  local new = copy(entry)
  new.model = model
  return new
end

function M.set_turn_stats(entry, output_tokens, duration_ms)
  local new = copy(entry)
  if output_tokens ~= nil then new.output_tokens = output_tokens end
  if duration_ms ~= nil then new.duration_ms = duration_ms end
  return new
end

function M.set_turn_terminal(entry, terminal)
  terminal = terminal or {}
  local usage = type(terminal.usage) == "table" and terminal.usage or {}
  local new = M.set_turn_stats(entry,
    usage.output_tokens or usage.completion_tokens,
    terminal.duration_ms)
  if terminal.model ~= nil then new.model = terminal.model end
  return new
end

-- A cold restore can end before a tool recorded an outcome. Keep the
-- missing outcome, but do not let the old row hold live transcript work.
function M.mark_historical_unsettled(entry)
  local new = copy(entry)
  new.historical_unsettled = true
  return new
end

function M.set_output(entry, output, err_flag, completion_delivery)
  local new = copy(entry)
  new.historical_unsettled = nil
  new.output = output
  new.error = err_flag
  new.completion_delivery = completion_delivery
  return new
end

function M.set_tool_call(entry, name, arguments, display, turn_id)
  local new = copy(entry)
  new.name = name
  new.arguments = arguments
  new.display = display
  if turn_id ~= nil then new.turn_id = turn_id end
  return new
end

function M.bind_canonical(entry, message_id, turn_id)
  local new = copy(entry)
  new.message_id = message_id
  new.turn_id = turn_id
  return new
end

function M.append_reasoning(entry, delta)
  local new = copy(entry)
  local prev = entry.reasoning or { text = "", streaming = true }
  new.reasoning = {
    text = (prev.text or "") .. delta,
    streaming = true,
    duration_ms = prev.duration_ms,
  }
  return new
end

function M.finalize_reasoning(entry, duration_ms)
  local new = copy(entry)
  local prev = entry.reasoning or { text = "", streaming = true }
  new.reasoning = {
    text = prev.text,
    streaming = false,
    duration_ms = duration_ms or prev.duration_ms,
  }
  return new
end

function M.finalize(entry, opts)
  local new = copy(entry)
  new.streaming = false
  if opts then
    if opts.model ~= nil then new.model = opts.model end
    if opts.duration_ms ~= nil then new.duration_ms = opts.duration_ms end
    if opts.text ~= nil then new.text = opts.text end
  end
  return new
end

return M
