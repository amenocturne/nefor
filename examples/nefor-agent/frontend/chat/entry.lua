-- One row of the transcript: how each kind is made. An entry is never changed in place;
-- another takes its place, so that the drawing of an entry can be kept until then.
--
--   role "user"       a prompt. `unrecorded` and `submissions` belong to one the
--                     conversation has not recorded yet (queued_input.lua)
--   role "assistant"  an answer, with `reasoning`; `streaming` until it is whole
--   role "tool"       a tool call and, once it ended, its `output`
--   role "graph"      how a workflow ended
--   role "system"     a line of text, an error, an instruction file or a compaction
--
-- `message_id` and `turn_id` say which recorded message an entry shows.
local error_value = require("nefor.error")
local with = require("frontend.chat.common").with

local M = {}

function M.user(text)
  return { role = "user", kind = "text", text = text }
end

function M.system(text)
  return { role = "system", kind = "text", text = text }
end

function M.error(title, message, retryable)
  return { role = "system", kind = "error", title = title, message = message, retryable = retryable == true }
end

-- === Answers ===

-- One that begins to stream.
function M.answer(message_id, turn_id)
  return {
    role = "assistant", kind = "stream", text = "", streaming = true,
    message_id = message_id, turn_id = turn_id,
  }
end

-- The answer when it is whole. `changes` can bring its text, and what `stats` returns.
function M.finished(answer, changes)
  local reasoning = answer.reasoning and with(answer.reasoning, { streaming = false })
  return with(with(answer, { streaming = false, reasoning = reasoning }), changes or {})
end

-- What the end of a message or of a turn tells about its answer, as far as it is known.
function M.stats(terminal)
  local usage = terminal.usage or {}
  return {
    model = terminal.model,
    duration_ms = terminal.duration_ms,
    output_tokens = usage.output_tokens or usage.completion_tokens,
  }
end

-- === Everything else ===

-- `raw_number` is what `/raw` finds it by.
function M.tool_call(id, raw_number)
  return { role = "tool", kind = "tool_call", id = id, raw_number = raw_number }
end

function M.graph_result(result)
  return {
    role = "graph", kind = "graph_result",
    run_id = result.run_id, run_name = result.run_name, status = result.status,
    nodes = result.nodes or {}, error = result.error, duration_ms = result.duration_ms,
    invocation_label = result.invocation_label,
  }
end

-- An instruction file the lead read, AGENTS.md or another.
function M.agents_md(notice)
  return { role = "system", kind = "agents_md", path = notice.path, text = notice.text, notice_id = notice.notice_id }
end

-- Why a compaction failed: a line of text, or { code, message, detail }.
local function failure_text(failure)
  if type(failure) == "string" then return failure end
  if not failure then return "Context compaction failed." end
  return error_value.display(failure, "context_compaction_failed", "Context compaction failed.")
end

-- `status` is "pending", "complete", "failed" or "interrupted". The id of the /compact that
-- asked for it is known only when the person asked.
function M.compaction(status, compaction, submission_id)
  local summary
  if status == "complete" then summary = "Context compacted."
  elseif status ~= "pending" then summary = failure_text(compaction.error) end
  return {
    role = "system", kind = "compaction", status = status,
    submission_id = submission_id, request_id = compaction.request_id,
    provider = compaction.provider, model = compaction.model, trigger = compaction.trigger,
    display_summary = summary,
  }
end

return M
