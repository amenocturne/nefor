-- Test-only observation of the staged composition's producer and bus,
-- installed through the example's fixture hook at the session opening.
return function(phase, value)
  if phase ~= "session-opening" then return value end
  local function trace_opening(body)
    local file = assert(io.open("startup-import-trace.jsonl", "a"))
    assert(file:write(nefor.json.encode(body), "\n"))
    assert(file:close())
  end
  trace_opening { kind = "opening", session_id = value.session_id, producer_id = value.producer_id }
  local decode_event = require("core.event").decode
  local watched = {
    ["sessions.session_start"] = true,
    ["sessions.flush_request"] = true, ["sessions.transition_failed"] = true,
    ["conversation.diagnostic"] = true, ["actor.handler_failed"] = true,
    ["chat.input.submit"] = true, ["conversation.provider.invoke.request"] = true,
    ["conversation.provider.invoke"] = true, ["tool.invoke"] = true, ["action.request"] = true,
  }
  local function observe(entry)
    local event = decode_event(entry)
    if not event or not watched[event.kind] then return end
    -- Executor instruction discovery asks Actions for Git roots; not an effect.
    if event.kind == "action.request" and event.body.operation == "git_worktree_root" then return end
    trace_opening(event.body)
  end
  nefor.bus.on_entry(observe)
  return value
end
