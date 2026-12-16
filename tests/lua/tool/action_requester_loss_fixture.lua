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
  if not failed then nefor.engine.exit(1) end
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
local backend_ready, requester_ready
local ids, cancels = {}, {}
local function start()
  if backend_ready and requester_ready then
    emit(survivor, nil, process("live"))
    nefor.engine.deliver(requester, wire { kind = "fixture.start" })
  end
end
-- The native mock echoes every line back: its requests to the fixture, and
-- the fixture's replies to the backend.
local backend
local native = require("libs.json-lines-plugin").new {
  name = "basic-tools",
  command = { "/bin/sh", "-c", [=[
    printf '%s\n' '{"ready":true}'
    while IFS= read -r line; do printf '%s\n' "$line"; done
  ]=] },
  on_ready = function()
    backend_ready = backend.ready()
    start()
  end,
  on_line = function(line)
    if line.operation == "capability.cancel" then
      cancels[#cancels + 1] = line.id
    elseif line.operation then
      local label = line.args.path or line.args.argv[1]
      ids[label] = line.id
      if ids.live and ids.lost and ids["lost-file"] then
        -- The native mock has received all three invocations and none has replied.
        nefor.engine.deliver(requester, wire { kind = "fixture.exit_now" })
      end
    elseif line.stream then
      backend.stream(line.id, line)
    else
      backend.result(line.id, line)
    end
  end,
}
backend = actions.attach_peer("basic-tools", {
  invoke = function(id, operation, args) return native.send { id = id, operation = operation, args = args } end,
  cancel = function(id)
    local delivered, fault = native.send { id = id, operation = "capability.cancel" }
    return delivered, fault
  end,
})
runtime.install()
runtime.spawn(actions)
runtime.spawn(native)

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

local function native_reply(line)
  nefor.engine.deliver("basic-tools", nefor.json.encode(line))
end
runtime.spawn {
  name = "fixture-observer",
  receive_msg = function(raw)
    local ev = event.decode(raw)
    if not ev then return end
    local kind, body = ev.kind, ev.body
    if kind == "fixture.requester_ready" then
      requester_ready = true
      start()
    elseif kind == "action.stream" or kind == "action.result" then
      check(body.caller == survivor, "lost requester received late output: " .. body.id)
      if body.caller ~= survivor then return end
      check(kind == "action.result" and body.id == "shared" and body.output == "survivor finished",
        "survivor's action did not settle normally")
      check(#cancels == 1 and cancels[1] == ids.lost, "expected exactly one native cancel for the lost process")
      if failed then return end
      finished = true
      print("action requester loss fixture complete")
      nefor.engine.exit(0)
    elseif kind == "actor.handler_failed" then
      check(false, body.message)
    end
  end,
}

function on_process_observation(observation)
  actions.on_process_observation(observation)
  if observation.kind ~= "exit" or observation.peer ~= requester then return end
  check(observation.outcome.kind == "signal" and observation.outcome.signal == 9,
    "requester did not terminate abruptly through the broker")
  native_reply { id = ids.lost, stream = "stdout", text = "late" }
  native_reply { id = ids.lost, error = "cancelled" }
  native_reply { id = ids["lost-file"], output = "late file" }
  native_reply { id = ids.live, output = "survivor finished" }
end
