local check_frame, log_error = ...
local host_log = nefor.log
nefor.log = { error = log_error, warn = function() end }
if type(host_log) == "function" then
  setmetatable(nefor.log, { __call = function(_, ...) return host_log(...) end })
end
local service = require("libs.conversation-manager.service").new()
local emitted, delivered, providers = {}, {}, {}
local function capture(payload) emitted[#emitted+1] = nefor.json.decode(payload) end
local function now() return "test" end
local settlements = require("libs.conversation-manager.settlement-ingress").new {
  now = now, encode = nefor.json.encode, mint = require("core.envelope").uuid_lite,
  try_send = function(payload) return nefor.engine.try_send(payload) end,
}
local manager = require("libs.conversation-manager.runtime").build{
  service=service, emit=capture, now=now, settlement_ingress=settlements,
}
nefor.engine = {
  now=function() return "test" end,
  check_frame=check_frame,
  send=capture,
}
local function record_write(value)
  delivered[#delivered + 1] = nefor.json.decode(nefor.json.encode(value)).body
  return true
end
-- The real plugin, with the output of its program left to the test.
local function plugin(name)
  nefor.spawn = function()
    return { write = function(_, line) return record_write(nefor.json.decode(line)) end }
  end
  local client = require("openai").start { name=name, base_url="http://unused" }
  local side = require("libs.compositors.provider").agent_side(name, client, { conversations=service:reader() })
  return { to_plugin = function(events) for _, event in ipairs(events) do side.handle(event.body) end end }
end
local function provider(name, translator)
  if not providers[name] and translator == "openai" then
    providers[name] = plugin(name)
  elseif not providers[name] then
    providers[name]=require("libs.compositors.translated-provider").spawn_spec(name, {}, {
      translator=require(translator or "libs.compositors.openai-translator").translator, tool_gate="tool-gate",
      selected_provider=function() return name end,
      conversations=service:reader(),
    })
    providers[name].send = record_write
  end
  return providers[name]
end
function _G.canonical_stock_install(build, specs, translator)
  return build(settlements, specs, translator, canonical_test_handle)
end
function canonical_test_handle(source, body, translator, payload)
  emitted, delivered = {}, {}
  local env={type="event",from=source,ts="test",body=body}
  manager.receive_msg{origin=payload and "step" or source,payload=payload or nefor.json.encode(env)}
  if body.kind=="conversation.compaction.prepare.request" then
    provider(body.provider,translator).to_plugin({env})
  end
  local cursor=1
  while cursor<=#emitted do
    local event=emitted[cursor]; cursor=cursor+1
    if event.body.kind=="conversation.provider.invoke" then
      provider(event.body.provider,translator).to_plugin({event})
    end
    assert(event.body.kind~="conversation.fact.rejected",nefor.json.encode(event.body))
    assert(event.body.kind~="conversation.query.rejected",nefor.json.encode(event.body))
  end
  return {events=nefor.json.mark_array(emitted),delivered=nefor.json.mark_array(delivered)}
end
