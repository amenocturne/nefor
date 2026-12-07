-- Drive the real example agent through its fixture hook (config/fixture.lua)
-- from the session it actually opens. The hook reloads this file for every
-- phase, so state shared between phases lives in globals.
local fixture = assert(os.getenv("NEFOR_STARTUP_FIXTURE"))
local json = nefor.json

local function finish(line)
  io.stdout:write(line, "\n")
  io.stdout:flush()
  nefor.engine.shutdown { code = 0, reason = "example startup fixture finished", grace_ms = 2000 }
end

-- Wrap the native send: record the request completions the fixture expects,
-- and fail the responses it names, as an unavailable bus would.
local function observe_sends(reject)
  local completions, rejected = {}, {}
  local send = nefor.engine.send
  nefor.engine.send = function(payload, ...)
    local body = json.decode(payload).body
    if (body.kind == "tool.result" or body.kind == "action.result") and reject[body.id] then
      rejected[body.id] = (rejected[body.id] or 0) + 1
      error("fixture: response unavailable")
    end
    if body.kind == "agentic_loop.request_completed" and reject[body.request_id] then
      assert(completions[body.request_id] == nil, "duplicate request completion")
      completions[body.request_id] = body
    end
    return send(payload, ...)
  end
  return completions, rejected
end

local function capability_loss(session_id, loop)
  local specs = FIXTURE_SPECS
  local ids = { ["request-git-worktree"] = true, ["request-lead-workflow"] = true }
  local completions, rejected = observe_sends(ids)
  local delivery
  local deliver = nefor.engine.deliver
  nefor.engine.deliver = function(peer, payload, ...)
    local body = json.decode(payload).body
    if peer == "git-worktree" and body.capability == "git_worktree_open" then
      assert(delivery == nil, "unexpected second worktree invocation")
      delivery = { peer = peer, body = body }
      return true
    end
    return deliver(peer, payload, ...)
  end

  local function check_loss(peer, trigger)
    local request = { "request-" .. peer }
    loop.acquire_request_obligation(request, "in-flight", session_id)
    trigger(specs[peer], request[1])
    assert(rejected[request[1]] == 2, peer .. ": expected the result and its fallback to be rejected")
    loop.settle_request_obligation(request, "in-flight")
    local result = completions[request[1]]
    assert(result and result.status == "error" and result.error.code == "capability_lost"
      and result.error.authority == peer and result.error.outcome == "unknown",
      ("%s: expected a capability_lost completion, got %s"):format(peer, json.encode(result)))
  end

  check_loss("git-worktree", function(spec, id)
    specs.actions.receive_msg({ origin = "step", payload = json.encode({
      type = "event", from = "mag", ts = 0, body = {
        kind = "action.request", executor = "actions", id = id, operation = "git_worktree_open",
        args = { repository = "/repo", path = "/worktree", branch = "fixture" },
      },
    }) })
    assert(delivery and delivery.body.capability == "git_worktree_open", "worktree open was not dispatched")
    spec.from_plugin({ { type = "event", from = "git-worktree", body = {
      kind = "capability.result", id = delivery.body.id, error = "fixture: worktree not found",
    } } })
  end)
  check_loss("lead-workflow", function(spec, id)
    -- Validation produces a tool response without consulting workflow state.
    spec.receive_msg({ origin = "tool-gate", payload = json.encode({
      type = "event", from = "tool-gate", ts = 0, body = {
        kind = "lead-workflow.tool.invoke", id = id, name = "mag-status", args = { run_id = false },
      },
    }) })
  end)
  finish("fixture: both capability losses reported")
end

local function mag_clean_exit(session_id, loop)
  local request = { "request-mag-clean-exit" }
  local completions = observe_sends({ [request[1]] = true })
  loop.acquire_request_obligation(request, "in-flight", session_id)
  assert(completions[request[1]] == nil)
  -- The fact as the engine reports it; the fixture hands it to lead-workflow
  -- the way its subscription would.
  FIXTURE_SPECS["lead-workflow"].receive_msg({ origin = "engine", payload = json.encode({
    type = "event", from = "engine", body = {
      kind = "engine.plugin_process_terminated", plugin = "mag", outcome = { kind = "clean_exit" },
    },
  }) })
  local result = assert(completions[request[1]], "clean exit without a transport fault must settle the request")
  assert(result.status == "error" and result.error.code == "mag_authority_lost"
    and result.error.outcome == "unknown", json.encode(result))
  finish("fixture: clean MAG exit settled")
end

local drivers = { ["capability-loss"] = capability_loss, ["mag-clean-exit"] = mag_clean_exit }

-- A TUI resume that fails before activation never submits the prompt the
-- person gave at startup.
local function watch_rejected_resume()
  local failed = false
  nefor.bus.on_event("chat.input.submit", function()
    io.stderr:write("fixture: unexpected startup submission\n")
  end)
  nefor.bus.on_event("sessions.transition_failed", function(entry)
    local body = json.decode(entry.payload).body
    if failed or body.session_id ~= "saved" or not body.resume_id then return end
    failed = true
    -- Activation follows the failure in the same turn; check after it.
    nefor.process.after(200, function()
      assert(FIXTURE_SUBMITS == 0, "startup prompt must wait for successful reconstruction")
      finish("fixture: rejected startup prompt remained unsubmitted")
    end)
  end)
end

return function(phase, value)
  if fixture == "resume-prompt" then
    if phase == "actor-start" then
      FIXTURE_SUBMITS = 0
      local loop
      for _, step in ipairs(value) do
        for _, spec in ipairs(step.actors or {}) do
          if spec.name == "agentic-loop" then loop = spec end
        end
      end
      local submit = loop.submit
      loop.submit = function(...)
        FIXTURE_SUBMITS = FIXTURE_SUBMITS + 1
        return submit(...)
      end
    elseif phase == "session-opening" then
      watch_rejected_resume()
    end
    return value
  end
  local driver = drivers[fixture]
  if not driver then return value end
  if phase == "actor-start" then
    FIXTURE_SPECS = {}
    for _, step in ipairs(value) do
      for _, spec in ipairs(step.actors or {}) do FIXTURE_SPECS[spec.name] = spec end
    end
  elseif phase == "cli-frontend" then
    -- Keep the session open for the driver: no prompt is submitted.
    return function() return "fixture-frontend" end
  elseif phase == "session-open" then
    driver(value.session_id, value.agentic_loop)
  end
  return value
end
