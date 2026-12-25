-- One row of the transcript: how each kind is made. An entry is never changed in place;
-- another takes its place, so that the drawing of an entry can be kept until then.
--
--   role "user"       a prompt, with its `place` in the conversation. `unread` and
--                     `submissions` belong to one the lead has not read yet (queued_input.lua)
--   role "assistant"  the answer to the request `request_id`, with its `reasoning`;
--                     `streaming` until it is whole
--   role "tool"       a tool call and, once it ended, its `output`
--   role "graph"      how a workflow ended
--   role "system"     a line of text, an error, an instruction file or a compaction
--
-- When an answer breaks off, the provider asks again, and the entry goes on with the next
-- attempt:
--
--   text = "Half a"                             the answer streams
--   text = "Half a", asking_again = true        it broke off
--   text = "Hal", broken_off = "Half a"         the next attempt streams
--   text = "Half an answer."                    it is whole
local error_value = require("nefor.error")
local common = require("frontend.chat.common")
local with = common.with
local NONE = common.NONE

local M = {}

function M.user(text)
  return { role = "user", kind = "text", text = text }
end

function M.system(text)
  return { role = "system", kind = "text", text = text }
end

-- `passes` is set when the same can go well the next time.
function M.error(title, message, passes)
  return { role = "system", kind = "error", title = title, message = message, passes = passes }
end

-- === Answers ===

-- One that begins to stream.
function M.answer(request_id)
  return { role = "assistant", kind = "stream", text = "", streaming = true, request_id = request_id }
end

-- It broke off. If the attempt before had come further, its text stays.
function M.broke_off(answer)
  local before = answer.broken_off or ""
  local text = #before > #answer.text and before or answer.text
  return with(answer, { text = text, broken_off = NONE, asking_again = true })
end

-- The next attempt at an answer that broke off.
function M.next_attempt(answer)
  return with(M.answer(answer.request_id), { broken_off = answer.text ~= "" and answer.text or nil })
end

-- The answer when nothing more comes. `changes` can bring its text, and what is known of it: the
-- `model`, `duration_ms` and `output_tokens`. If the last attempt said nothing, the text of the
-- one before is all there is.
function M.finished(answer, changes)
  local reasoning = answer.reasoning and with(answer.reasoning, { streaming = false })
  local finished = with(with(answer, { streaming = false, reasoning = reasoning }), changes or {})
  local text = finished.text ~= "" and finished.text or finished.broken_off or ""
  return with(finished, { text = text, broken_off = NONE, asking_again = NONE })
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

-- `status` is "pending", "complete", "failed" with a `reason`, or "interrupted".
function M.compaction(status, compaction, reason)
  return {
    role = "system", kind = "compaction", status = status, request_id = compaction.request_id,
    provider = compaction.provider, model = compaction.model, trigger = compaction.trigger,
    summary = status == "complete" and "Context compacted." or status == "failed" and failure_text(reason) or nil,
  }
end

return M
