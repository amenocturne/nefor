-- Drive the staged example through the shared test wrapper
-- from the session it actually opens. The hook reloads this file for every
-- phase, so state shared between phases lives in globals.
local fixture = assert(os.getenv("NEFOR_STARTUP_FIXTURE"))
local json = nefor.json
local protocol

local function workflow(loop, event, ids)
  loop.receive_msg { origin = "step", payload = json.encode {
    type = "event", from = "lead-workflow", ts = 0, body = event { request_ids = ids, run_id = ids[1] },
  } }
end

local function finish(line)
  io.stdout:write(line, "\n")
  io.stdout:flush()
end

-- Wrap the native send: record the request completions the fixture expects,
-- and fail the responses it names, as if they weren't JSON.
local function observe_sends(reject)
  local completions, rejected, losses = {}, {}, {}
  local send, encode = nefor.engine.send, json.encode
  json.encode = function(value)
    local body = type(value) == "table" and value.body
    if body and (body.kind == "tool.result" or body.kind == "action.result") and reject[body.id] then
      rejected[body.id] = (rejected[body.id] or 0) + 1
      return nil, "fixture: response unavailable"
    end
    return encode(value)
  end
  nefor.engine.send = function(payload, ...)
    local body = json.decode(payload).body
    if body.kind == protocol.capability_lost.kind or body.kind == protocol.mag_lost.kind then
      losses[#losses + 1] = { origin = "step", payload = payload }
      return true
    end
    if body.kind == "agentic_loop.request_completed" and reject[body.request_id] then
      assert(completions[body.request_id] == nil, "duplicate request completion")
      completions[body.request_id] = body
    end
    return send(payload, ...)
  end
  return completions, rejected, function(loop)
    loop.receive_msg(assert(table.remove(losses, 1), "expected a loss message"))
  end
end

local function capability_loss(loop)
  local specs = FIXTURE_SPECS
  local ids = { ["request-git-worktree"] = true, ["request-lead-workflow"] = true }
  local completions, rejected, deliver_loss = observe_sends(ids)
  -- Keep the worktree open away from the real process; the fixture answers it.
  local delivery
  local git_name = "git-worktree"
  local git = specs[git_name]
  local child = git.child
  git.child = { write = function(_, payload)
    local request = git_name == "git-worktree" and json.decode(payload)
    if request and request.operation == "git_worktree_open" then
      assert(delivery == nil, "unexpected second worktree invocation")
      delivery = { peer = git_name, request = request }
      return true
    end
    return child:write(payload)
  end }

  local function check_loss(peer, trigger)
    local request = { "request-" .. peer }
    workflow(loop, protocol.workflow_started, request)
    trigger(specs[peer], request[1])
    assert(rejected[request[1]] == 2, peer .. ": expected the result and its fallback to be rejected")
    deliver_loss(loop)
    workflow(loop, protocol.workflow_ended, request)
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
    assert(delivery, "worktree open was not dispatched")
    spec.on_stdout(json.encode({ id = delivery.request.id, output = {
      ok = false, error = { operation = "open", kind = "missing", message = "fixture: worktree not found" },
    } }))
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

local function mag_clean_exit(loop)
  local request = { "request-mag-clean-exit" }
  local completions, _, deliver_loss = observe_sends({ [request[1]] = true })
  workflow(loop, protocol.workflow_started, request)
  assert(completions[request[1]] == nil)
  -- The full on_exit would tell exec that its required MAG child is gone while it is still running.
  local report_loss = require("runtime.process_loss") {
    tools = {
      files = { dependency_lost = function() end },
      gate = {},
      actions = FIXTURE_SPECS.actions,
    },
    providers = {},
  }
  report_loss("mag", "mag stopped", true)
  deliver_loss(loop)
  local result = assert(completions[request[1]], "clean exit without a transport fault must settle the request")
  assert(result.status == "error" and result.error.code == "mag_authority_lost"
    and result.error.outcome == "unknown", json.encode(result))
  finish("fixture: clean MAG exit settled")
end

local drivers = { ["capability-loss"] = capability_loss, ["mag-clean-exit"] = mag_clean_exit }

return function(phase, value)
  local driver = drivers[fixture]
  if not driver then return value end
  if phase == "actor-start" then
    FIXTURE_SPECS = {}
    for _, spec in ipairs(value) do FIXTURE_SPECS[spec.name] = spec end
  elseif phase == "session-open" then
    protocol = require("nefor.agentic_loop_protocol")
    driver(value.agentic_loop)
  end
  return value
end
