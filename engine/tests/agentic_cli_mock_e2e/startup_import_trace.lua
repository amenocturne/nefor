-- Test-only observation of the staged composition's actual IDs and bus,
-- installed through the example's fixture hook at the session opening.
return function(phase, value)
if phase ~= "session-opening" then return value end
local startup_request_id, resume_id = value.request_id, value.resume_id
local function trace_opening(body)
  local file = assert(io.open("startup-import-trace.jsonl", "a"))
  assert(file:write(nefor.json.encode(body), "\n"))
  assert(file:close())
end
trace_opening { kind = "opening", request_id = startup_request_id, resume_id = resume_id }
local decode_event = require("core.event").decode
local watched = {
  ["sessions.session_start"] = true, ["sessions.resume_done"] = true,
  ["sessions.flush_request"] = true, ["sessions.transition_failed"] = true,
  ["conversation.diagnostic"] = true, ["actor.handler_failed"] = true,
  ["chat.input.submit"] = true, ["conversation.provider.invoke.request"] = true,
  ["conversation.provider.invoke"] = true, ["tool.invoke"] = true, ["action.request"] = true,
}
nefor.bus.on_fold(function(entry)
  if entry.historical then
    trace_opening { kind = "historical row" }
    return
  end
  local event = decode_event(entry)
  if not event or not watched[event.kind] then return end
  -- Executor instruction discovery asks Actions for Git roots; not an effect.
  if event.kind == "action.request" and event.body.operation == "git_worktree_root" then return end
  trace_opening(event.body)
  if event.kind == "sessions.transition_failed" and event.body.resume_id == resume_id then
    nefor.bus.on_fold(function(late)
      if late.historical then trace_opening { kind = "late historical row" } end
      local saved = decode_event(late)
      if saved and saved.kind == "sessions.transition_failed" then
        trace_opening { kind = "late fold saw opening failure", resume_id = saved.body.resume_id }
      end
    end)
  end
end)
return value
end
