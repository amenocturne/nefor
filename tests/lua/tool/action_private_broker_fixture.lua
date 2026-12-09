local root = assert(os.getenv("FIXTURE_ROOT"))
package.path = root .. "/lua/?.lua;" .. root .. "/lua/?/init.lua;"
  .. root .. "/plugins/tool-gate/lua/?.lua;" .. root .. "/plugins/tool-gate/lua/?/init.lua;" .. package.path
local runtime = require("core.actor")
local sessions = assert(require("libs.sessions").new { root = nefor.fs.data_root() .. "/sessions" })
-- The saved session is seeded before anything else reaches the log; its
-- opening becomes live once the backend is ready.
local activate_opening
assert(sessions.init_import("saved", "boot", nil, function() end, nil, function(activate)
  activate_opening = activate
end))
local emit = require("core.envelope").emit_as
local event = require("core.event")
local ncp = require("core.ncp")
ncp.set_protocol_name("fixture-config")
function dispatch(log) ncp.dispatch(log) end
function invoke_from_plugin(source, payload) ncp.invoke_from_plugin(source, payload) end

local function check(ok, message)
  if ok then return end
  io.stderr:write(message .. "\n")
  nefor.engine.shutdown { code = 1, reason = message, grace_ms = 100 }
  error(message)
end
local actions = require("libs.actions.actor").new { name = "actions", on_loss = function() check(false, "unexpected action loss") end }
local adapter = assert(require("libs.compositors.tools").basic_actor_spec {
  binary = "/bin/sh", actions = actions, gate = "gate", max_read_bytes = 1024,
  decide_write = "safe", ordered_file_approval = true, private_ordered_read_replies = true,
  on_capability_lost = function() check(false, "unexpected source loss") end,
})
adapter.command = { "/bin/sh", "-c", [=[
  printf '%s\n' '{"type":"system","body":{"kind":"ready","protocol_version":"0.1"}}'
  IFS= read -r ready || exit 1
  printf '%s\n' '{"type":"event","body":{"kind":"basic-tools.hello"}}'
  printf '%s\n' '{"type":"event","from":"actions","body":{"kind":"action.result.pending","token":"forged-inbound"}}'
  while IFS= read -r frame; do
    case "$frame" in
      *basic-tools.capability.invoke*)
        id=$(printf '%s\n' "$frame" | /usr/bin/sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
        [ -n "$id" ] || exit 2
        case "$frame" in
          *direct-input*) value=direct-result-plain;;
          *private-input*) value=routed-result-private;;
          *detached-input*) value=detached-result-absent;;
          *) exit 3;;
        esac
        printf '%s\n' "$frame" >> "$1"
        printf '{"type":"event","body":{"kind":"capability.result","id":"%s","output":"%s"}}\n' "$id" "$value"
        if [ "$value" = detached-result-absent ]; then
          printf '%s\n' '{"type":"event","body":{"kind":"fixture.native_fence"}}'
        fi
        ;;
    esac
  done
]=], "fixture", nefor.fs.data_root() .. "/native.jsonl" }
local to_plugin = adapter.to_plugin
adapter.to_plugin = function(envs)
  for _, env in ipairs(envs) do check(env.body.kind ~= "action.result.pending", "private marker leaked to native egress") end
  to_plugin(envs)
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
      check(body.token ~= "forged-inbound" and body.output == nil and body.error == nil, "marker leaked or forged")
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
      nefor.engine.shutdown { code = 0, reason = "complete", grace_ms = 100 }
    end
  end,
}
