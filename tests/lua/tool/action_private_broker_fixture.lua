local root = assert(os.getenv("FIXTURE_ROOT"))
package.path = root .. "/lua/?.lua;" .. root .. "/lua/?/init.lua;"
  .. root .. "/plugins/tool-gate/lua/?.lua;" .. root .. "/plugins/tool-gate/lua/?/init.lua;" .. package.path
local runtime = require("core.actor")
local sessions = assert(require("libs.sessions").new { root = nefor.fs.data_root() .. "/sessions" })
-- The saved session is published before anything else reaches the log; its
-- opening becomes live once the backend is ready.
local activate_opening
local imported, count = sessions.init_import("saved", "boot", nil, function() end, nil, function(activate)
  activate_opening = activate
end)
assert(imported)
nefor.bus.set_resumed_predicate(function(position) return position <= count end)
local emit = require("core.envelope").emit_as
local event = require("core.event")
local ncp = require("core.ncp")
ncp.set_protocol_name("fixture-config")
function dispatch(log) ncp.dispatch(log) end
function invoke_from_plugin(source, payload) ncp.invoke_from_plugin(source, payload) end

local function check(ok, message)
  if ok then return end
  io.stderr:write(message .. "\n")
  nefor.engine.exit(1)
  error(message)
end
local actions = require("libs.actions.actor").new { name = "actions", on_loss = function() check(false, "unexpected action loss") end }
local adapter = assert(require("libs.compositors.tools").basic_actor_spec {
  binary = "/bin/sh", actions = actions, gate = "gate", max_read_bytes = 1024,
  decide_write = "safe",
  on_capability_lost = function() check(false, "unexpected source loss") end,
})
adapter.command = { "/bin/sh", "-c", [=[
  printf '%s\n' '{"ready":true}'
  while IFS= read -r line; do
    case "$line" in
      *'"operation":"read_file"'*)
        id=$(printf '%s\n' "$line" | /usr/bin/sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
        [ -n "$id" ] || exit 2
        case "$line" in
          *direct-input*) value=direct-result-plain;;
          *private-input*) value=routed-result-private;;
          *detached-input*) value=detached-result-absent;;
          *) exit 3;;
        esac
        printf '%s\n' "$line" >> "$1"
        printf '{"id":"%s","output":"%s"}\n' "$id" "$value"
        ;;
    esac
  done
]=], "fixture", nefor.fs.data_root() .. "/native.jsonl" }
local deliver = nefor.engine.deliver
nefor.engine.deliver = function(peer, payload)
  check(peer ~= "basic-tools" or not payload:find("action.result.pending", 1, true),
    "private marker leaked to native egress")
  return deliver(peer, payload)
end
-- Mark on the bus that the detached result line has been handled.
local from_plugin_lines = adapter.from_plugin_lines
adapter.from_plugin_lines = function(lines)
  from_plugin_lines(lines)
  for _, line in ipairs(lines) do
    if line:find("detached-result-absent", 1, true) then emit("fixture", nil, { kind = "fixture.native_fence" }) end
  end
end
runtime.install()
runtime.spawn(actions)
runtime.spawn(adapter)
runtime.spawn(sessions)
local terminals, markers, fence = 0, 0, false
runtime.spawn {
  name = "fixture",
  receive_msg = function(entry)
    local ev = event.decode(entry)
    if not ev then return end
    local kind, body = ev.kind, ev.body
    if kind == "basic-tools.hello" then
      activate_opening()
    elseif kind == "sessions.resume_done" then
      emit("fixture", nil, { kind = "action.request", executor = "actions", id = "direct", operation = "read_file",
        args = { path = "direct-input" } })
      for seq, spec in ipairs({{"private", true}, {"detached", false}}) do
        emit("mag", nil, { kind = "basic-tools.file.execute", sequence = seq, id = spec[1], from = "tool-node",
          invocation = { actor_id = "tool-node", capability_id = spec[1] }, name = "read_file",
          args = { path = spec[1] .. "-input" }, subscribed = spec[2] })
      end
    elseif kind == "action.result.pending" then
      check(body.output == nil and body.error == nil, "marker leaked private data")
      markers = markers + 1
    elseif kind == "action.result" then
      check(body.id == "direct" and body.output == "direct-result-plain", "unexpected public action result")
      terminals = terminals + 1
    elseif kind == "tool.result" then
      check(body.id == "private" and body.output == "routed-result-private" and markers == 1, "private order or bytes lost")
      terminals = terminals + 1
    elseif kind == "fixture.native_fence" then
      fence = true
    elseif kind == "actor.handler_failed" or kind == "sessions.transition_failed" then
      check(false, body.message)
    end
    if terminals == 2 and fence then
      print("private action broker fixture complete")
      nefor.engine.exit(0)
    end
  end,
}
