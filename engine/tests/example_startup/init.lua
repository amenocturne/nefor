-- Exercise the shipped init and checkout loader without downloading packages
-- or starting any peers.
local root = assert(os.getenv("NEFOR_DEV_DIR"))
local fixture = assert(os.getenv("NEFOR_STARTUP_FIXTURE"))
NEFOR_CONFIG_DIR = root .. "/examples/nefor-agent"
local read = dofile
function dofile(path)
  local value = read(path)
  if path == NEFOR_CONFIG_DIR .. "/config/packages.lua" then
    value.da.dev = assert(os.getenv("CARGO_TARGET_DIR"))
  end
  return value
end
package.preload.config = function()
  assert(fixture ~= "prepare", "preparation must not compose actors")
  if fixture == "bad-config" then error("fixture: malformed config", 0) end
  local no_peers = fixture == "mag-clean-exit" or fixture == "capability-loss" or fixture == "resume-prompt"
    or fixture == "missing-cli-resume"
  return { active = { providers = no_peers and {} or { { kind = "fixture-unknown" } } } }
end
if fixture == "mag-clean-exit" or fixture == "capability-loss" then
  local session_id = "fixture-session"
  package.preload["libs.sessions"] = function()
    return { new = function()
      return { name = "sessions", current_id = function() return session_id end, init = function() end }
    end }
  end

  -- Assemble the real example agent, but drive its actor specs without starting peers.
  package.path = root .. "/lua/?.lua;" .. root .. "/lua/?/init.lua;" .. package.path
  local specs = {}
  local actor = require("core.actor")
  actor.spawn = function(spec) specs[spec.name] = spec end

  local json = nefor.json
  local completions = {}
  local delivered
  nefor.engine.deliver = function(_, payload) delivered = json.decode(payload).body end
  nefor.engine.send = function(payload)
    local body = json.decode(payload).body
    -- Reject the response and its fallback, not the request completion.
    if body.kind == "tool.result" then error("fixture: response unavailable") end
    if body.kind == "agentic_loop.request_completed" then completions[body.request_id] = body end
  end

  dofile(NEFOR_CONFIG_DIR .. "/init.lua")
  local loop = specs["agentic-loop"]
  if fixture == "mag-clean-exit" then
    -- Drive the real composition's process-fact path without a writer fault.
    local ids = { "request-mag-clean-exit" }
    loop.acquire_request_obligation(ids, "in-flight", session_id)
    assert(completions[ids[1]] == nil)
    dispatch({ { origin = "engine", payload = json.encode({ type = "event", from = "engine", body = {
      kind = "engine.plugin_process_terminated", plugin = "mag", outcome = { kind = "clean_exit" },
    } }) } })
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
    loop.settle_request_obligation(ids, "in-flight")
    local result = completions[ids[1]]
    assert(result and result.status == "error" and result.error.code == "capability_lost"
      and result.error.authority == peer and result.error.outcome == "unknown",
      ("%s: expected a capability_lost completion, got %s"):format(peer, json.encode(result)))
  end

  check_loss("git-worktree", function(spec, id)
    spec.to_plugin({ { type = "event", from = "tool-gate", body = {
      kind = "git-worktree.tool.invoke", id = id, name = "git_worktree_open",
      args = { repository = "/repo", path = "/worktree", branch = "fixture" },
    } } })
    spec.from_plugin({ { type = "event", from = "git-worktree", body = {
      kind = "capability.result", id = delivered.id, error = "fixture: worktree not found",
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
  require("core.actor").spawn = function(spec) specs[spec.name] = spec end
  nefor.bus.on_event = function(kind, callback)
    subscriptions[#subscriptions + 1] = { kind, callback }
  end
  nefor.engine.send = function(payload) emitted[#emitted + 1] = payload end
  nefor.engine.defer = function(callback) deferred[#deferred + 1] = callback end
  local json = nefor.json
  local cursor = 1
  local function drain()
    while cursor <= #emitted do
      local payload = emitted[cursor]
      cursor = cursor + 1
      local env = json.decode(payload)
      -- spawn is stubbed above, so deliver the canonical Step to the loop here.
      specs["agentic-loop"].receive_msg({ payload = payload, origin = "step" })
      for _, sub in ipairs(subscriptions) do
        if sub[1] == env.body.kind then sub[2]({ payload = payload, origin = "step" }) end
      end
    end
  end
  local function events(kind)
    local found = {}
    for _, payload in ipairs(emitted) do
      local body = json.decode(payload).body
      if body.kind == kind then found[#found + 1] = body end
    end
    return found
  end

  dofile(NEFOR_CONFIG_DIR .. "/init.lua")
  drain()
  local failure = assert(events("sessions.transition_failed")[1])
  assert(failure.session_id == "saved" and failure.resume_id and #deferred == 0)
  local cancelled = events("agentic_loop.request_completed")
  assert(#cancelled == 1 and cancelled[1].status == "interrupted")
  assert(#events("conversation.context.request") == 0 and #events("mag.load") + #events("mag.build") == 0)

  -- Make the same ID resumable under a new opening and finish context restore.
  assert(io.open(nefor.fs.data_root() .. "/sessions/saved.jsonl", "w")):close()
  assert(specs.sessions.resume("saved", false) == "saved")
  drain()
  local opened = assert(events("sessions.session_start")[1])
  assert(opened.resume_id ~= failure.resume_id and #events("conversation.context.request") == 0)
  assert(#deferred == 1)
  deferred[1]()
  drain()
  local query = assert(events("conversation.context.request")[1])
  specs["agentic-loop"].receive_msg({ origin = "conversation-manager", payload = json.encode({
    type = "event", from = "conversation-manager", ts = 0, body = {
      kind = "conversation.context.snapshot", request_id = query.request_id, found = false,
    },
  }) })
  drain()
  -- Empty context admits only ordinary conversation/lead program setup. The
  -- stub does not acknowledge the create, so the loop is not ready yet.
  assert(#events("agentic_loop.ready") == 0)
  local appended = events("conversation.fact.append")
  assert(#appended == 1 and appended[1].fact.kind == "created")
  assert(#events("mag.load") + #events("mag.build") == 1 and #events("mag.execute") == 0)
  assert(#events("chat.input.submit") == 0)
  assert(#events("agentic_loop.request_completed") == 1)
  print("fixture: startup prompt interrupted and not retried")
  os.exit(0)
end
if fixture == "missing-cli-resume" then
  for _, kind in ipairs({ "chat.input.submit", "sessions.flush_request" }) do
    nefor.bus.on_event(kind, function() io.stderr:write("unexpected startup event: " .. kind .. "\n") end)
  end
end
return dofile(NEFOR_CONFIG_DIR .. "/init.lua")
