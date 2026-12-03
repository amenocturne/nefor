local make = dofile(package.searchpath("kinds", package.path):match("^(.*)/") .. "/../../../../tests/lua/mag-kernel/compaction_boundary_fixture.lua")
local thresholds = { soft_percent = 60, step_percent = 10, hard_percent = 90 }
local function eq(a, b) assert(a == b, tostring(a) .. " ~= " .. tostring(b)) end
local function last(out, kind)
  for i = #out, 1, -1 do if out[i].kind == kind then return out[i] end end
end
local function count(out, kind)
  local n = 0; for _, m in ipairs(out) do if m.kind == kind then n = n + 1 end end; return n
end
-- An authored StopTurn is not actor teardown. Hold the hard automatic
-- compaction's receipt and prove a stale success cannot revive that turn.
do
  local t = make(thresholds, 95, "supported", nil, true)
  local function deliver(value)
    return t.transport.raw.deliver({ messages = {{ message = { value = value } }} })
  end
  local function absent() return { present = false, value = "" } end
  local function begin(id, text)
    deliver { constructor = "Begin", value = { turn_id = id, occurrence = id == "old" and 1 or 2,
      selection = { provider = "p", model = "m", reasoning_effort = absent(), provider_options = {} },
      messages = {{ content = text, submission_ids = nefor.json.mark_array({}),
        delivery_id = absent(), input_cause = absent(), authored_prompt = { present = true, value = text } }} } }
  end
  begin("old", "old turn waits at hard compaction")
  t.transport.pump("request_compaction")
  local stale = assert(t.transport.pending_compact)
  local operation = assert(t.op())
  eq(count(t.out, "capability.invoke"), 0)
  deliver { constructor = "StopTurn", value = { turn_id = "other", reason = "unrelated" } }
  eq(#t.transport.queue, 0)
  eq(count(t.facts, "turn_interrupted"), 0)
  deliver { constructor = "StopTurn", value = { turn_id = "old", reason = "addressed stop" } }
  local cancel = assert(t.transport.pump("cancel_compaction"))
  eq(cancel.args.request_id, operation.request_id)
  eq(count(t.facts, "turn_interrupted"), 1)
  eq(last(t.facts, "turn_interrupted").turn_id, "old")
  stale.done({ kind = "Ok", value = { status = "compacted", request_id = operation.request_id } })
  eq(count(t.out, "capability.invoke"), 0)
  t.transport.pump() -- manager cancellation accepted in the deferred facet
  t.view.latest_response_usage = nil
  begin("fresh", "human submitted a fresh turn")
  t.transport.pump()
  eq(count(t.out, "capability.invoke"), 1)
  eq(count(t.facts, "turn_interrupted"), 1)
  eq(last(t.facts, "turn_started").turn_id, "fresh")
end
