local root = assert(os.getenv("FIXTURE_ROOT"))
package.path = root .. "/lua/?.lua;" .. root .. "/lua/?/init.lua;"
  .. root .. "/plugins/tool-gate/lua/?.lua;" .. root .. "/plugins/tool-gate/lua/?/init.lua;" .. package.path
local runtime = require("core.actor")
local sessions = assert(require("libs.sessions").new { root = nefor.fs.data_root() .. "/sessions" })
local emit = require("core.envelope").emit_as
local event = require("core.event")
local scenario = assert(os.getenv("FIXTURE_SCENARIO"))
local ncp = require("core.ncp")
function dispatch(log) ncp.dispatch(log) end
function invoke_from_plugin(source, payload) ncp.invoke_from_plugin(source, payload) end

local losses, advertised = 0, 0
local actions = require("libs.actions.actor").new {
  name = "actions",
  on_loss = function(peer)
    assert(peer == "basic-tools")
    losses = losses + 1
  end,
}
local adapter = assert(require("libs.compositors.tools").basic_actor_spec {
  binary = "/bin/sh", actions = actions, gate = "gate", max_read_bytes = 1024,
  classify_command = function() return "safe" end, classify_argv = function() return "safe" end,
  decide_write = "safe", on_capability_lost = function() error("unexpected adapter loss") end,
})
adapter.command = { "/bin/sh", "-c", [=[
  printf '%s\n' '{"type":"system","body":{"kind":"ready","protocol_version":"0.1"}}'
  IFS= read -r ready || exit 1
  printf '%s\n' '{"type":"event","body":{"kind":"basic-tools.hello"}}'
  for n in 1 2; do
    IFS= read -r frame || exit 1
    printf '%s\n' "$frame" >> "$1"
  done
  if [ "$2" = goodbye ]; then
    printf '%s\n' '{"type":"event","body":{"kind":"basic-tools.goodbye"}}'
  fi
]=], "fixture", nefor.fs.data_root() .. "/native.jsonl", scenario }

local function direct(id, path)
  emit("fixture", nil, { kind = "action.request", executor = "actions", id = id,
    operation = "read_file", args = { path = path } })
end
local function routed(id, path)
  emit("gate", nil, { kind = "basic-tools.tool.invoke", id = id, name = "read_file", args = { path = path } })
end
local terminals = {}
local function check(ok, message)
  if ok then return end
  io.stderr:write(message .. "\n")
  nefor.engine.shutdown { code = 1, reason = message, grace_ms = 100 }
end

-- A late-ready backend must catch up on discovery, never on this old command.
emit("gate", nil, { kind = "gate.hello" })
routed("before-attach", "before-attach")
runtime.install()
runtime.spawn(actions)
runtime.spawn(adapter)
runtime.spawn(sessions)
nefor.plugins.spawn { name = "idle", command = { "/bin/cat" } }
runtime.spawn {
  name = "fixture",
  receive_msg = function(entry)
    local ev = event.decode(entry)
    if not ev then return end
    local kind, body = ev.kind, ev.body
    if kind == "gate.tools.advertise" then
      advertised = advertised + 1
    elseif kind == "basic-tools.hello" then
      check(advertised == 1, "late backend did not catch up on gate discovery")
      assert(sessions.init("saved", "boot"))
    elseif kind == "sessions.resume_done" then
      -- Two positional replay windows in the broker log, with real work
      -- between windows (no replay flags on the raw entries).
      local function replay_control(control, from_resume)
        emit("sessions", nil, { kind = "sessions." .. control, from_resume = from_resume,
          session_id = body.session_id, producer_id = body.producer_id, resume_id = "fixture-opening" })
      end
      replay_control("session_start", true)
      replay_control("replay.start")
      direct("saved-framed-1", "saved-framed-1")
      replay_control("replay.end")
      direct("live-direct", "live-direct")
      routed("live-routed", "live-routed")
      replay_control("replay.start")
      routed("saved-framed-2", "saved-framed-2")
      replay_control("replay.end")
      nefor.engine.send('{"type":"system","from":"fixture","body":{"kind":"action.request","executor":"actions","id":"malformed","operation":"read_file","args":{"path":"malformed"}}}')
    elseif kind == "action.result" or kind == "tool.result" then
      if kind == "action.result" and body.caller ~= "fixture" then return end
      check(body.id == "live-direct" or body.id == "live-routed" or body.id == "after-loss",
        "unexpected terminal for " .. tostring(body.id))
      check(not terminals[body.id], "duplicate terminal for " .. body.id)
      terminals[body.id] = body.error
      check(type(body.error) == "string", "expected terminal failure")
      if body.id == "after-loss" then
        check(losses == 1 and advertised == 1, "duplicate loss or discovery")
        check(body.error:find("not ready", 1, true), "backend still accepts actions after loss")
        print("action broker fixture complete")
        nefor.engine.shutdown { code = 0, reason = "complete", grace_ms = 100 }
      end
    elseif kind == "engine.plugin_process_terminated" and body.plugin == "basic-tools" then
      -- Allow both Lua action settlements (including the routed mapping) to drain.
      local function finish()
        if terminals["live-direct"] and terminals["live-routed"] then
          check(losses == 1, "termination and goodbye settled the same outage twice")
          local detail = scenario == "goodbye" and "backend stopped" or "backend lost"
          check(terminals["live-direct"]:find(detail, 1, true), "wrong loss fact settled the action")
          direct("after-loss", "after-loss")
        else
          nefor.engine.defer(finish)
        end
      end
      nefor.engine.defer(finish)
    elseif kind == "actor.handler_failed" or kind == "sessions.transition_failed" then
      check(false, body.message)
    end
  end,
}
