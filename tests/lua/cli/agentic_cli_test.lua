-- Frontend contract tests: no provider, tty, stdin, or timing heuristic.
local subscriptions, sent, exits, timers = {}, {}, {}, {}
local out, err = {}, {}
local ready = false
local failures, interruptions = {}, {}
local loop = {
  is_ready = function() return ready end,
  fail_request = function(id, error) failures[#failures + 1] = { id = id, error = error } end,
  interrupt_request = function(id) interruptions[#interruptions + 1] = id end,
}
nefor.bus.on_event = function(pattern, callback) subscriptions[#subscriptions + 1] = { pattern, callback } end
nefor.process = { spawn = function(spec) timers[#timers + 1] = spec; return #timers end }
local function record_send(payload) sent[#sent + 1] = nefor.json.decode(payload) end
nefor.engine.send = record_send
nefor.engine.try_send = function(payload)
  record_send(payload)
  return true
end
nefor.engine.shutdown = function(spec) exits[#exits + 1] = spec end
nefor.io.read_line = function() error("headless must never read stdin") end
local old_out, old_err = io.stdout, io.stderr
io.stdout = { write = function(_, s) out[#out + 1] = s end, flush = function() end }
io.stderr = { write = function(_, s) err[#err + 1] = s end, flush = function() end }
local cli = require("libs.cli")
local function emit(body, tags)
  tags = tags or {}
  local entry = { origin = tags.origin or "step", target = tags.target, historical = tags.historical,
    payload = nefor.json.encode({ type = tags.type or "event", from = tags.from or "tool-gate", body = body }) }
  for _, sub in ipairs(subscriptions) do if sub[1] == "*" or sub[1] == body.kind then sub[2](entry) end end
end
local session_bus = { from = "sessions" }
local function lifecycle(kind, fields, tags)
  fields.kind = "sessions." .. kind
  emit(fields, tags or session_bus)
end
local function reset()
  subscriptions, sent, exits, timers, out, err, failures, interruptions = {}, {}, {}, {}, {}, {}, {}, {}
  ready = false
end
local function start(format, initial_session_id, resume_id)
  return cli.start { is_ready = loop.is_ready, fail_request = loop.fail_request,
    interrupt_request = loop.interrupt_request, initial_session_id = initial_session_id, resume_id = resume_id,
    prompt = "question", format = format, readiness = {
    required_plugins = { "tool-gate" },
    required_provider = function() return "provider" end,
    required_tools = { "read_file" },
  } }
end
local function prerequisites()
  emit { kind = "provider.hello" }
  emit { kind = "tool-gate.hello" }
  emit { kind = "tool.register", tools = { { name = "read_file" } } }
end
local function activate()
  lifecycle("session_start", { session_id = "s1", producer_id = "sessions-producer" })
  prerequisites()
  assert(#sent == 0, "session activation cannot bypass context readiness")
  ready = true
  emit { kind = "agentic_loop.ready" }
  assert(#sent == 1 and sent[1].body.kind == "chat.input.submit")
  assert(sent[1].body.text == "question" and sent[1].body.submission_id)
end

local suspect_provenance = {
  { from = "foreign" }, { from = "sessions", target = "cli" }, { from = "sessions", origin = "engine" },
  { from = "sessions", type = "system" }, { from = "sessions", historical = true },
}
local function no_activation()
  assert(#err == 0 and #sent == 0 and #out == 0 and #exits == 0 and #failures == 0,
    "rejected lifecycle input must not activate, submit, print, or fail")
end

do
  local id = start("json", nil, "opening")
  ready = true
  prerequisites()
  local function event(kind, fields, tags)
    local body = { session_id = "s1", producer_id = "sessions-producer", resume_id = "opening", request_id = id }
    for key, value in pairs(fields or {}) do body[key] = value end
    lifecycle(kind, body, tags)
  end
  event("resume_done")
  lifecycle("session_start", { session_id = "stale-fresh", producer_id = "sessions-producer" })
  for _, tags in ipairs(suspect_provenance) do
    event("session_start", { from_resume = true }, tags)
    event("resume_done")
    no_activation()
  end
  for _, fields in ipairs({ { from_resume = "true" }, { from_resume = true, resume_id = "other" },
      { from_resume = true, request_id = "other" }, { from_resume = true, producer_id = "" } }) do
    event("session_start", fields)
    event("resume_done")
    no_activation()
  end
  event("session_start", { from_resume = true })
  event("session_start", { from_resume = true, session_id = "stale-session" })
  event("resume_done", { session_id = "stale-session" })
  no_activation()
  event("replay.start", { count = 10 })
  event("resume_done") -- Old saved completion inside a cooperative replay chunk.
  no_activation()
  event("replay.end")
  no_activation()
  for _, tags in ipairs(suspect_provenance) do
    event("resume_done", nil, tags)
    event("transition_failed", { operation = "resume", message = "bad provenance" }, tags)
    no_activation()
  end
  for _, fields in ipairs({ { session_id = "other" }, { request_id = "other" }, { request_id = false },
      { producer_id = "other" }, { resume_id = "earlier" }, { resume_id = "" } }) do
    event("resume_done", fields)
    event("transition_failed", { operation = "resume", message = "wrong identity",
      session_id = fields.session_id, request_id = fields.request_id, producer_id = fields.producer_id,
      resume_id = fields.resume_id })
    no_activation()
  end
  event("transition_failed", { operation = "resume", message = {}, before_activation = "true" })
  event("transition_failed", { operation = "resume", message = "not pre-activation", before_activation = true })
  no_activation()
  ready = false
  event("resume_done")
  assert(table.concat(err) == "session_id: s1\n" and #sent == 0, "resume does not bypass context commit")
  event("resume_done", { session_id = "stale-session" })
  lifecycle("session_start", { session_id = "stale-session", producer_id = "sessions-producer" })
  assert(#err == 1, "late starts and duplicate completion cannot switch the session")
  ready = true
  emit { kind = "agentic_loop.ready" }
  assert(#sent == 1 and sent[1].body.kind == "chat.input.submit" and sent[1].body.submission_id == id)
end

for _, stage in ipairs({ "before activation", "reconstruction" }) do
  reset()
  local id = start("json", nil, "opening")
  local function failure(fields, tags)
    local body = { operation = "resume", message = stage, session_id = "s1", producer_id = "sessions-producer",
      resume_id = "opening", request_id = id }
    for key, value in pairs(fields or {}) do body[key] = value end
    lifecycle("transition_failed", body, tags)
  end
  if stage == "reconstruction" then
    lifecycle("session_start", { session_id = "s1", producer_id = "sessions-producer",
      from_resume = true, resume_id = "opening", request_id = id })
  end
  for _, tags in ipairs(suspect_provenance) do
    failure({ before_activation = true }, tags)
    no_activation()
  end
  failure({ resume_id = "other", before_activation = true })
  failure({ request_id = "other", before_activation = true })
  no_activation()
  ready = true
  if stage == "before activation" then
    failure() -- Only an explicitly marked rejection can fail before the opening.
    no_activation()
    failure({ before_activation = true })
    assert(#sent == 0, "pre-activation rejection must neither submit nor flush")
  else
    failure()
    assert(#exits == 0 and #sent == 1 and sent[1].body.kind == "sessions.flush_request")
    emit { kind = "sessions.flush_done", request_id = id }
  end
  local outcome = nefor.json.decode(table.concat(out))
  assert(exits[1].code == 1 and outcome.error.code == "session_failure" and outcome.error.message == stage)
  assert(table.concat(err) == "nefor: " .. stage .. "\n")
end

reset()
do
  local id = start("json")
  activate()
  assert(sent[1].body.submission_id == id)
  local actor = require("core.actor")
  actor.install()
  actor.spawn { name = "cli-fixture", receive_msg = function(entry)
    if nefor.json.decode(entry.payload).body.kind == "test.actor_fault" then
      error("synthetic CLI error", 0)
    end
  end }
  emit { kind = "test.actor_fault" }
  local report = table.remove(sent, 2).body
  assert(report.kind == "actor.handler_failed")
  emit(report)
  assert(#out == 0 and #exits == 0 and #failures == 0, "stderr diagnostic does not settle the request")
  actor._reset()
  emit { kind = "agentic_loop.idle" }
  emit { kind = "mag.run_result", status = "completed" }
  emit { kind = "agentic_loop.request_completed", request_id = "unrelated", status = "success" }
  assert(#out == 0 and #exits == 0, "no activity/count/turn heuristics")
  emit { kind = "agentic_loop.request_completed", request_id = id, session_id = "s1", status = "success", answer = "final" }
  assert(#exits == 0 and #out == 0, "wait for durable session flush")
  assert(sent[2].body.kind == "sessions.flush_request")
  emit { kind = "sessions.flush_done", request_id = id }
  local answer = nefor.json.decode(table.concat(out))
  assert(answer.session_id == "s1" and answer.request_id == id and answer.answer == "final")
  assert(exits[1].code == 0 and #exits == 1)
  emit { kind = "agentic_loop.request_completed", request_id = id, status = "success", answer = "duplicate" }
  assert(#exits == 1)
  assert(table.concat(err) == "session_id: s1\nnefor: Lua actor failed: cli-fixture: synthetic CLI error\n")
end

reset()
do
  local id = start("text")
  activate()
  emit { kind = "chat.tool.popup_request", id = "permission-1" }
  assert(sent[2].body.kind == "tool.permission_response" and sent[2].body.decision == "deny")
  assert(failures[1].id == id and failures[1].error.code == "approval_required")
  assert(#exits == 0, "approval failure must settle accepted work")
  emit { kind = "agentic_loop.request_completed", request_id = id, status = "error", error = failures[1].error }
  emit { kind = "sessions.flush_done", request_id = id }
  assert(exits[1].code == 1 and #out == 0)
end
reset()
do
  local id = start("json")
  activate()
  emit { kind = "agentic_loop.request_completed", request_id = id, status = "success", answer = "not durable" }
  emit { kind = "engine.plugin_process_terminated", plugin = "basic-tools" }
  assert(#exits == 0, "plugin death during flush must not bypass the barrier")
  emit { kind = "sessions.flush_done", request_id = id, error = { code = "persistence_failed", message = "disk full" } }
  assert(exits[1].code == 1)
  assert(nefor.json.decode(table.concat(out)).status == "error")
end
reset()
do
  local id = start("json")
  activate()
  emit { kind = "agentic_loop.request_completed", request_id = id,
    status = "success", answer = "canonical" }
  emit { kind = "engine.plugin_process_terminated", plugin = "basic-tools" }
  emit { kind = "engine.plugin_process_terminated", plugin = "tool-gate" }
  assert(#exits == 0 and #out == 0, "later plugin deaths preserve the flush barrier")
  emit { kind = "sessions.flush_done", request_id = id }
  local result = nefor.json.decode(table.concat(out))
  assert(result.status == "success" and result.answer == "canonical",
    "canonical request completion is immutable while flushing")
  assert(exits[1].code == 0)
end
reset()
do
  local id = start("json")
  activate()
  emit { kind = "agentic_loop.request_completed", request_id = id, status = "interrupted" }
  emit { kind = "sessions.flush_done", request_id = id }
  assert(exits[1].code == 130)
end
reset()
do
  local id = start("json")
  activate()
  emit { kind = "engine.interrupt_requested", signal = "SIGINT" }
  emit { kind = "engine.interrupt_requested", signal = "SIGINT" }
  assert(interruptions[1] == id and #interruptions == 1)
  assert(#exits == 0 and #out == 0, "SIGINT waits for canonical request settlement")
  emit { kind = "mag.run_result", run_id = "lead-run", status = "killed" }
  assert(#exits == 0, "run terminal alone is not request completion")
  emit { kind = "agentic_loop.request_completed", request_id = id, session_id = "s1",
    status = "interrupted", error = { code = "interrupted", message = "request interrupted" } }
  assert(sent[#sent].body.kind == "sessions.flush_request" and #exits == 0)
  emit { kind = "sessions.flush_done", request_id = id }
  assert(exits[1].code == 130)
end
reset()
do
  local id = start("json")
  activate()
  emit { kind = "engine.plugin_process_terminated", plugin = "mock-plugin" }
  assert(#failures == 0 and #exits == 0, "optional plugin death must not cancel accepted work")
  emit { kind = "engine.plugin_process_terminated", plugin = "provider" }
  assert(failures[1].id == id and failures[1].error.code == "plugin_terminated")
  assert(#exits == 0 and #out == 0, "required plugin death waits for canonical request settlement")
  emit { kind = "agentic_loop.request_completed", request_id = id, session_id = "s1",
    status = "error", error = failures[1].error }
  assert(sent[#sent].body.kind == "sessions.flush_request" and #exits == 0)
  emit { kind = "sessions.flush_done", request_id = id }
  assert(exits[1].code == 1)
end
-- The canonical request diagnostic is authoritative whether the CLI sees the
-- gate's OS exit before completion, or only while waiting for persistence.
for _, exit_first in ipairs({ false, true }) do
  reset()
  local id = start("json")
  activate()
  local function gate_exit()
    emit { kind = "engine.plugin_process_terminated", plugin = "tool-gate" }
  end
  if exit_first then gate_exit() end
  local diagnostic = { code = "capability_lost", authority = "tool-gate", outcome = "unknown",
    message = "Capability delivery failed; accepted outcomes are unknown" }
  emit { kind = "agentic_loop.request_completed", request_id = id, session_id = "s1",
    status = "error", error = diagnostic }
  if not exit_first then gate_exit() end
  assert(#out == 0 and #exits == 0, "gate death must not bypass the flush barrier")
  emit { kind = "sessions.flush_done", request_id = id }
  local result = nefor.json.decode(table.concat(out))
  assert(result.status == "error" and result.error.code == "capability_lost")
  assert(result.error.authority == "tool-gate" and result.error.outcome == "unknown")
  assert(result.error.message == diagnostic.message, "OS accounting cannot rewrite canonical completion")
  assert(#exits == 1 and exits[1].code == 1)
end
reset()
do
  local id = start("json")
  emit { kind = "sessions.flush_done", request_id = id }
  assert(#out == 0 and #exits == 0, "unsolicited flush completion cannot finish(nil)")
  activate()
  emit { kind = "agentic_loop.request_completed", request_id = id, status = "success", answer = "not persisted" }
  emit { kind = "sessions.persistence_failed", message = "uncorrelated fault" }
  assert(#exits == 0, "uncorrelated persistence failure cannot bypass flush")
  emit { kind = "sessions.persistence_failed", request_id = id, message = "flush owner failed" }
  local result = nefor.json.decode(table.concat(out))
  assert(result.status == "error" and result.error.code == "session_failure")
  assert(#exits == 1 and exits[1].code == 1)
  emit { kind = "sessions.flush_done", request_id = id }
  assert(#exits == 1, "late flush acknowledgment is inert")
end
reset()
do
  local id = start("json")
  activate()
  local send = nefor.engine.send
  nefor.engine.send = function(payload)
    if nefor.json.decode(payload).body.kind == "sessions.flush_request" then error("writer unavailable") end
    return send(payload)
  end
  emit { kind = "agentic_loop.request_completed", request_id = id, status = "error", error = { message = "rejected" } }
  nefor.engine.send = send
  assert(#exits == 1 and exits[1].code == 1)
  assert(nefor.json.decode(table.concat(out)).error.code == "session_failure")
end
reset()
start("json")
timers[1].on_exit()
assert(#exits == 0 and sent[1].body.kind == "sessions.flush_request")
emit { kind = "sessions.flush_done", request_id = sent[1].body.request_id }
assert(exits[1].code == 1 and nefor.json.decode(table.concat(out)).error.code == "startup_failure")
reset()
local invalid, invalid_err = cli.start { is_ready = loop.is_ready, fail_request = loop.fail_request,
  interrupt_request = loop.interrupt_request, prompt = " ", readiness = {} }
assert(invalid == nil and invalid_err.code == "invalid_startup_arguments")
assert(#exits == 0 and #timers == 0)
reset()
local id = start("json", "already-active")
assert(table.concat(err) == "session_id: already-active\n")
ready = true
emit { kind = "provider.hello" }
emit { kind = "tool-gate.hello" }
emit { kind = "tool.register", tools = { { name = "read_file" } } }
assert(#sent == 1 and sent[1].body.submission_id == id)
assert(cli.configure == nil and cli.run == nil)
io.stdout, io.stderr = old_out, old_err
print("agentic_cli_test: all assertions passed")
