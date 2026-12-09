local lua_root = assert(os.getenv("FIXTURE_LUA_ROOT"))
package.path = lua_root .. "/?.lua;" .. lua_root .. "/?/init.lua;" .. package.path
local actor = require("core.actor")
local ncp = require("core.ncp")
ncp.set_protocol_name("fixture-config")
local emit = require("core.envelope").emit_as
local provider = require("libs.compositors.provider")
local attaching = os.getenv("FIXTURE_ATTACH") == "1"
local name = "fixture-provider"
local catalogs, lookalikes, settlements = 0, 0, 0
-- The fake peer keeps its stdout open (fd 3): the broker closes a peer whose
-- stdout ends, and with an out-of-process executor that close lands before
-- the fixture's offers are routed.
local native_ready = [[printf '%s\n' '{"type":"system","body":{"kind":"ready","protocol_version":"0.1"}}'; exec /bin/cat 3>&1 >/dev/null]]
local function start(target, witness)
  emit("sessions", target, { kind = "sessions.session_start", session_id = "s", producer_id = "p",
    fixture_lookalike = witness })
end
local function prepare()
  emit("fixture", nil, { kind = "conversation.compaction.prepare.request", provider = name,
    request_id = "waiting", model = "m", policy = { kind = "Thresholds" } })
end
local function offer_preparation()
  prepare()
  start(name, "addressed")
  start("other-peer", "elsewhere")
  -- The same ID joins existing catalog work rather than sending again. A
  -- premature reset would request another catalog before the real start.
  prepare()
end

function dispatch(log)
  ncp.dispatch(log)
end

actor.install()
local spec = provider.spawn_spec(name, { "/bin/sh", "-c", native_ready }, {
  selected_provider = function() return name end,
  conversations = { context = function() error("unexpected context read") end },
  translator = function()
    return {
      kinds = { models_list_requested = "fixture.catalog" },
      compaction_capability = function() return { kind = "supported" } end,
      deliver = function(body)
        assert(body.kind == "fixture.catalog")
        catalogs = catalogs + 1
      end,
      inbound = function() end,
    }
  end,
})
local to_plugin = spec.to_plugin
spec.to_plugin = function(envs)
  to_plugin(envs)
  for _, env in ipairs(envs) do
    if env.body.kind == "fixture.barrier" then
      assert(catalogs == 1)
      start(nil)
    end
  end
end

nefor.bus.on_event("sessions.session_start", function(entry)
  local body = nefor.json.decode(entry.payload).body
  if body.fixture_lookalike then
    assert(entry.origin == "step" and entry.target ~= nil)
    lookalikes = lookalikes + 1
  end
end)
nefor.bus.on_event("conversation.compaction.prepared", function(entry)
  local body = nefor.json.decode(entry.payload).body
  settlements = settlements + 1
  assert(settlements == 1 and catalogs == 1 and lookalikes == 2)
  assert(body.request_id == "waiting" and body.outcome.kind == "Error"
    and body.outcome.error.code == "compaction_session_changed")
  print("fixture: matched start settled preparation")
  nefor.engine.shutdown { code = 0, reason = "fixture complete", grace_ms = 100 }
end)
if attaching then
  offer_preparation()
  start(nil)
end
actor.spawn(spec)
-- The live case waits for the real NCP ready handshake before offering work.
local ingress = ncp.invoke_from_plugin_batch
function invoke_from_plugin_batch(source, lines)
  ingress(source, lines)
  if not attaching and source == name then
    offer_preparation()
    emit("fixture", nil, { kind = "fixture.barrier" })
  end
end
