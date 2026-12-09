local root = assert(os.getenv("FIXTURE_ROOT"))
package.path = root .. "/lua/?.lua;" .. root .. "/lua/?/init.lua;" .. package.path
local runtime = require("core.actor")
local emit = require("core.envelope").emit_as
local event = require("core.event")
local ncp = require("core.ncp")
ncp.set_protocol_name("fixture-config")
function dispatch(log) ncp.dispatch(log) end
function invoke_from_plugin(source, payload) ncp.invoke_from_plugin(source, payload) end

local actions_name, requester, survivor = "actions", "fixture-requester", "fixture-survivor"
local finished, failed
local function check(ok, message)
  if ok then return end
  io.stderr:write(message .. "\n")
  if not failed then nefor.engine.shutdown { code = 1, reason = message, grace_ms = 100 } end
  failed = true
end
local actions = require("libs.actions.actor").new {
  name = actions_name,
  on_loss = function(peer)
    if not finished then check(false, "unexpected backend loss: " .. peer) end
  end,
}
local function wire(body)
  return nefor.json.encode { type = "event", body = body }
end
local function request(id, operation, args)
  return { kind = "action.request", executor = actions_name, id = id, operation = operation, args = args }
end
local function process(label)
  return request("shared", "process.exec", { argv = { label }, cwd = ".",
    timeout = { present = false, milliseconds = 0 } })
end

local ready = [[printf '%s\n' '{"type":"system","body":{"kind":"ready","protocol_version":"0.1"}}'
  IFS= read -r ready || exit 1
]]
runtime.install()
runtime.spawn(actions)
runtime.spawn {
  name = "basic-tools", receive_msg = function() end, to_plugin = function() end,
  from_plugin = actions.bind_peer("basic-tools"),
  command = { "/bin/sh", "-c", ready .. [=[
    printf '%s\n' '{"type":"event","body":{"kind":"basic-tools.hello"}}'
    while IFS= read -r frame; do
      case "$frame" in
        *basic-tools.capability.*)
          printf '{"type":"event","body":{"kind":"fixture.native","frame":%s}}\n' "$frame" ;;
        *) printf '%s\n' "$frame" ;;
      esac
    done
  ]=] },
}

runtime.spawn {
  name = requester, receive_msg = function() end, to_plugin = function() end,
  command = { "/bin/sh", "-c", ready .. [=[
    printf '%s\n' '{"type":"event","body":{"kind":"fixture.requester_ready"}}'
    IFS= read -r start || exit 1
    printf '%s\n' "$1" "$2"
    IFS= read -r die || exit 1
    kill -KILL "$$"
  ]=], "fixture", wire(process("lost")), wire(request("file", "read_file", { path = "lost-file" })) },
}

local backend_ready, requester_ready
local ids, cancels = {}, {}
local function native_reply(body)
  nefor.engine.deliver("basic-tools", wire(body))
end
runtime.spawn {
  name = "fixture-observer",
  receive_msg = function(raw)
    local ev = event.decode(raw)
    if not ev then return end
    local kind, body = ev.kind, ev.body
    if kind == "basic-tools.hello" or kind == "fixture.requester_ready" then
      if kind == "basic-tools.hello" then backend_ready = true else requester_ready = true end
      if backend_ready and requester_ready then
        emit(survivor, nil, process("live"))
        nefor.engine.deliver(requester, wire { kind = "fixture.start" })
      end
    elseif kind == "fixture.native" then
      local frame = body.frame.body
      if frame.kind == "basic-tools.capability.invoke" then
        local label = frame.args.path or frame.args.argv[1]
        ids[label] = frame.id
        if ids.live and ids.lost and ids["lost-file"] then
          -- The native mock has received all three invocations and none has replied.
          nefor.engine.deliver(requester, wire { kind = "fixture.exit_now" })
        end
      elseif frame.kind == "basic-tools.capability.cancel" then
        cancels[#cancels + 1] = frame.id
      end
    elseif kind == "engine.plugin_process_terminated" and body.plugin == requester then
      check(raw.origin == "engine" and body.outcome.kind == "signal" and body.outcome.signal == 9,
        "requester did not terminate abruptly through the broker")
      -- Run after the action actor has consumed the same loss fact. The mock
      -- echoes commands in stdin order, then supplies late native output.
      nefor.engine.defer(function()
        native_reply { kind = "capability.stream", id = ids.lost, stream = "stdout", text = "late" }
        native_reply { kind = "capability.result", id = ids.lost, error = "cancelled" }
        native_reply { kind = "capability.result", id = ids["lost-file"], output = "late file" }
        native_reply { kind = "capability.result", id = ids.live, output = "survivor finished" }
      end)
    elseif kind == "action.stream" or kind == "action.result" then
      check(body.caller == survivor, "lost requester received late output: " .. body.id)
      if body.caller ~= survivor then return end
      check(kind == "action.result" and body.id == "shared" and body.output == "survivor finished",
        "survivor's action did not settle normally")
      check(#cancels == 1 and cancels[1] == ids.lost, "expected exactly one native cancel for the lost process")
      if failed then return end
      finished = true
      print("action requester loss fixture complete")
      nefor.engine.shutdown { code = 0, reason = "complete", grace_ms = 100 }
    elseif kind == "actor.handler_failed" then
      check(false, body.message)
    end
  end,
}
