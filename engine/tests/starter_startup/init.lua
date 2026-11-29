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
  return { active = { providers = fixture == "capability-loss" and {} or { { kind = "fixture-unknown" } } } }
end
if fixture == "capability-loss" then
  local session_id = "fixture-session"
  package.preload["libs.sessions"] = function()
    return { new = function()
      return { name = "sessions", current_id = function() return session_id end, init = function() end }
    end }
  end

  -- Assemble the real starter, but drive its actor specs without starting peers.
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
return dofile(NEFOR_CONFIG_DIR .. "/init.lua")
