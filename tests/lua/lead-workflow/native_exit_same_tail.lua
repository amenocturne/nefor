local ncp = require("core.ncp")
local actor = require("core.actor")
local route = require("config.file-approval-route").new("gate", "basic-tools")
local epoch, held, losses = 0, nil, 0
local seen, at_dispatch = {}, {}
local finished, missing = "mag-run-finished", "mag-run-unsettled"

function dispatch(log)
  epoch = epoch + 1
  local which = {}
  for _, row in ipairs(log) do
    local env = nefor.json.decode(row.payload)
    local body = env.body
    if body.kind == "mag.run_result" and body.run_id == finished then which.result = true end
    if row.origin == "engine" and body.kind == "engine.plugin_process_terminated" and body.plugin == "mag" then
      which.exit = true
    end
  end
  if which.result and which.exit then
    local mag_present = false
    for _, peer in ipairs(nefor.engine.plugins()) do if peer == "mag" then mag_present = true end end
    at_dispatch[epoch] = { mag_present = mag_present }
  end
  route(log)
end

function invoke_from_plugin_batch(source, lines)
  for _, raw in ipairs(lines) do
    local env = nefor.json.decode(raw)
    if source == "mag" and env.body.kind == "mag.run_result" then
      assert(not held, "only one terminal is held")
      held = raw
    else
      ncp.invoke_from_plugin_batch(source, { raw })
    end
  end
end

local noop = function() end
local lead = assert(require("libs.lead-workflow").new({
  tool_gate = "gate", sessions_root = "/var/empty", current_session_id = function() return "test-session" end,
  resolve_model_snapshot = noop, decide_capability = noop,
  agentic_loop = {
    capability_lost = noop, acquire_request_obligation = noop, settle_request_obligation = noop,
    record_request_outcome = noop, relay_run_completion = noop, fail_request = noop, interrupt_request = noop,
    lead_scoped_id = noop, current_request_ids = function() return {} end,
    mag_authority_lost = function() losses = losses + 1 end,
  },
}, true))
local register = lead._internals.register_active_run
local registry = lead._internals.run_registry
assert(register(finished, {}, nil, nil, "finished", "test-session"))
assert(register(missing, {}, nil, nil, "missing", "test-session"))
actor.install()
actor.spawn(lead)
nefor.bus.on_entry(function(row, before_attachment)
  local decoded = nefor.json.decode(row.payload)
  local body = decoded.body
  if (body.kind == "mag.run_result" or (body.kind == "engine.plugin_process_terminated" and body.plugin == "mag")) then
    local a, b = registry:get(finished), registry:get(missing)
    seen[#seen+1] = { epoch = epoch, kind = body.kind, origin = row.origin, target = row.target,
      before_attachment = before_attachment, from = decoded.from, exit = body.outcome and body.outcome.kind,
      finished = a.status, missing = b.status, losses = losses,
      finished_body = a.canonical_body, missing_body = b.canonical_body }
  end
end)

function release_terminal()
  assert(held and #seen == 0 and losses == 0, "terminal must really be held until exit accounting")
  local raw = held
  held = nil
  ncp.invoke_from_plugin_batch("mag", { raw })
end

function verify_exit_tail()
  assert(#seen == 2, "must observe exactly the accepted peer terminal and genuine exit: " .. #seen)
  local a, b = seen[1], seen[2]
  assert(a.kind == "mag.run_result" and a.origin == "step" and a.from == "mag")
  assert(b.kind == "engine.plugin_process_terminated" and b.origin == "engine" and b.from == "engine" and b.exit == "clean_exit")
  assert(a.epoch == b.epoch and at_dispatch[a.epoch] and not at_dispatch[a.epoch].mag_present,
    "one real dispatch tail with MAG absent from the recipient snapshot")
  assert(a.target == nil and b.target == nil and not a.before_attachment and not b.before_attachment)
  assert(a.finished == "completed" and b.finished == "completed")
  assert(a.finished_body.result.text == "usable result" and b.finished_body == a.finished_body)
  assert(a.missing ~= "unknown" and b.missing == "unknown" and b.missing_body == nil)
  assert(a.losses == 0 and b.losses == 1 and losses == 1)
end
