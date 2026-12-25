-- Drive the staged example through the shared test wrapper
-- from the session it actually opens. The hook reloads this file for every
-- phase, so state shared between phases lives in globals.
--
-- With "lost mag", MAG ends while a request of the lead waits for a workflow.
local lost = assert(os.getenv("NEFOR_STARTUP_FIXTURE")) == "lost mag"
local json = nefor.json

local function lose_mag(loop)
  local protocol = require("nefor.agentic_loop_protocol")
  local request = "request-mag"
  local loss, completion
  local send = nefor.engine.send
  nefor.engine.send = function(payload, ...)
    local body = json.decode(payload).body
    if body.kind == protocol.mag_lost.kind then
      loss = body
      return
    end
    if body.kind == "agentic_loop.request_completed" and body.request_id == request then
      assert(not completion, "duplicate request completion")
      completion = body
    end
    return send(payload, ...)
  end
  local function hears(body)
    loop.receive_msg { origin = "step", payload = json.encode { type = "event", from = "lead-workflow", ts = 0, body = body } }
  end

  hears(protocol.workflow_started { request_ids = { request }, run_id = request })
  assert(not completion)
  -- The full on_exit would tell exec that a program it needs is gone while it still runs.
  require("runtime.process_loss") {
    tools = { files = { dependency_lost = function() end }, gate = {}, actions = FIXTURE_SPECS.actions },
  }("mag", "mag stopped", true)
  hears(assert(loss, "nobody hears that MAG is gone"))
  hears(protocol.workflow_ended { request_ids = { request }, run_id = request })
  assert(completion and completion.status == "error" and completion.error.code == "mag_authority_lost"
    and completion.error.outcome == "unknown", json.encode(completion))
  io.stdout:write("fixture: the request heard of the loss\n")
  io.stdout:flush()
end

return function(phase, value)
  if not lost then return value end
  if phase == "actor-start" then
    FIXTURE_SPECS = {}
    for _, spec in ipairs(value) do FIXTURE_SPECS[spec.name] = spec end
  elseif phase == "session-open" then
    lose_mag(value.agentic_loop)
  end
  return value
end
