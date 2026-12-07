-- Exercise the shipped init and checkout loader without downloading packages
-- or starting any peers.
local root = assert(os.getenv("NEFOR_DEV_DIR"))
local fixture = assert(os.getenv("NEFOR_STARTUP_FIXTURE"))
NEFOR_CONFIG_DIR = assert(os.getenv("NEFOR_STARTUP_EXAMPLE"))
local read = dofile
function dofile(path)
  local value = read(path)
  if path == NEFOR_CONFIG_DIR .. "/config/packages.lua" then
    local specs = value
    value = function(checkouts)
      checkouts.da = assert(os.getenv("CARGO_TARGET_DIR"))
      return specs(checkouts)
    end
  end
  return value
end
if fixture == "shared-model-default" then
  package.preload["libs.agentic-loop"] = function()
    return { new = function(options)
      assert(options.model == "fixture-stock-model", options.model)
      print("fixture: engine selected authored stock model")
      os.exit(0)
    end }
  end
end
if fixture == "mag-clean-exit" or fixture == "capability-loss" then
  local session_id = "fixture-session"
  package.preload["libs.sessions"] = function()
    return { new = function()
      return { name = "sessions", current_id = function() return session_id end, init = function() end,
        producer_id = function() return "fixture-producer" end }
    end }
  end

  -- Assemble the real example agent, but drive its actor specs without starting peers.
  package.path = root .. "/lua/?.lua;" .. root .. "/lua/?/init.lua;" .. package.path
  local specs = {}
  local actor = require("core.actor")
  actor.spawn = function(spec) specs[spec.name] = spec end

  local json = nefor.json
  local completions = {}
  local delivery, rejected = nil, {}
  nefor.engine.deliver = function(peer, payload)
    assert(delivery == nil, "unexpected second native invocation")
    delivery = { peer = peer, body = json.decode(payload).body }
  end
  nefor.engine.send = function(payload)
    local body = json.decode(payload).body
    -- Reject the response and its fallback, not the request completion.
    if body.kind == "tool.result" or body.kind == "action.result" then
      rejected[body.id] = (rejected[body.id] or 0) + 1
      error("fixture: response unavailable")
    end
    if body.kind == "agentic_loop.request_completed" then
      assert(completions[body.request_id] == nil, "duplicate request completion")
      completions[body.request_id] = body
    end
  end

  dofile(NEFOR_CONFIG_DIR .. "/init.lua")
  local loop = specs["agentic-loop"]
  if fixture == "mag-clean-exit" then
    -- A clean MAG exit without a writer fault must still settle the request.
    local ids = { "request-mag-clean-exit" }
    loop.acquire_request_obligation(ids, "in-flight", session_id)
    assert(completions[ids[1]] == nil)
    local entry = { origin = "engine", payload = json.encode({ type = "event", from = "engine", body = {
      kind = "engine.plugin_process_terminated", plugin = "mag", outcome = { kind = "clean_exit" },
    } }) }
    -- The real actor subscription would deliver this fact to lead-workflow.
    specs["lead-workflow"].receive_msg(entry)
    dispatch({ entry })
    local result = assert(completions[ids[1]], "clean exit without a transport fault must settle the request")
    assert(result.status == "error" and result.error.code == "mag_authority_lost"
      and result.error.outcome == "unknown")
    print("fixture: clean MAG exit settled")
    os.exit(0)
  end
  local function check_loss(peer, trigger)
    local ids = { "request-" .. peer }
    loop.acquire_request_obligation(ids, "in-flight", session_id)
    trigger(specs[peer], ids[1])
    assert(rejected[ids[1]] == 2, "expected the result and its fallback to be rejected")
    loop.settle_request_obligation(ids, "in-flight")
    local result = completions[ids[1]]
    assert(result and result.status == "error" and result.error.code == "capability_lost"
      and result.error.authority == peer and result.error.outcome == "unknown",
      ("%s: expected a capability_lost completion, got %s"):format(peer, json.encode(result)))
  end

  check_loss("git-worktree", function(spec, id)
    spec.from_plugin({ { type = "event", from = "git-worktree", body = { kind = "git-worktree.hello" } } })
    specs.actions.receive_msg({ origin = "step", payload = json.encode({
      type = "event", from = "mag", ts = 0, body = {
        kind = "action.request", executor = "actions", id = id, operation = "git_worktree_open",
        args = { repository = "/repo", path = "/worktree", branch = "fixture" },
      },
    }) })
    assert(delivery and delivery.peer == "git-worktree" and delivery.body.capability == "git_worktree_open")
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
  print("fixture: both capability losses reported")
  os.exit(0)
end
if fixture == "resume-prompt" then
  package.path = root .. "/lua/?.lua;" .. root .. "/lua/?/init.lua;" .. package.path
  local specs, subscriptions, emitted, deferred = {}, {}, {}, {}
  local startup_submits = 0
  require("core.actor").spawn = function(spec)
    specs[spec.name] = spec
    if spec.name == "agentic-loop" then
      local submit = spec.submit
      spec.submit = function(...)
        startup_submits = startup_submits + 1
        return submit(...)
      end
    end
  end
  nefor.bus.on_event = function(kind, callback)
    subscriptions[#subscriptions + 1] = { kind, callback }
  end
  local function append(payload, target)
    emitted[#emitted + 1] = { payload = payload, target = target, origin = "step" }
    return #emitted
  end
  nefor.engine.send = append
  nefor.engine.try_send_indexed = append
  nefor.engine.defer = function(callback) deferred[#deferred + 1] = callback end
  local json = nefor.json
  local cursor = 1
  local function drain()
    while cursor <= #emitted do
      local entry = emitted[cursor]
      cursor = cursor + 1
      local env = json.decode(entry.payload)
      -- spawn is stubbed above, so deliver the canonical Step to the loop here.
      specs["agentic-loop"].receive_msg(entry)
      for _, sub in ipairs(subscriptions) do
        if sub[1] == env.body.kind then sub[2](entry) end
      end
    end
  end
  local function events(kind)
    local found = {}
    for _, entry in ipairs(emitted) do
      local body = json.decode(entry.payload).body
      if body.kind == kind then found[#found + 1] = body end
    end
    return found
  end

  dofile(NEFOR_CONFIG_DIR .. "/init.lua")
  assert(startup_submits == 0, "startup prompt must wait for successful reconstruction")
  drain()
  local failure = assert(events("sessions.transition_failed")[1])
  assert(failure.session_id == "saved" and failure.resume_id and #deferred == 0)
  assert(#events("agentic_loop.request_completed") == 0, "a held prompt was never admitted")
  assert(#events("conversation.context.request") == 0 and #events("mag.load") + #events("mag.build") == 0)

  assert(#events("sessions.session_start") == 0 and #events("sessions.resume_done") == 0)
  assert(#events("chat.input.submit") == 0 and #events("mag.execute") == 0)
  print("fixture: rejected startup prompt remained unsubmitted")
  os.exit(0)
end
if fixture == "missing-cli-resume" then
  for _, kind in ipairs({ "chat.input.submit", "sessions.flush_request" }) do
    nefor.bus.on_event(kind, function() io.stderr:write("unexpected startup event: " .. kind .. "\n") end)
  end
end
return dofile(NEFOR_CONFIG_DIR .. "/init.lua")
