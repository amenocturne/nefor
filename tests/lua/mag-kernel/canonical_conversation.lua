local check_frame, log_error = ...
local host_log = nefor.log
nefor.log = { error = log_error, warn = function() end }
if type(host_log) == "function" then
  setmetatable(nefor.log, { __call = function(_, ...) return host_log(...) end })
end
local store = require("libs.conversation-manager").new()
-- The lead's conversation is with the manager, and those of agents are as anybody can put
-- them together from the bus.
local histories = require("libs.conversation-history")
local agents = histories.new()
local conversations = {}
function conversations.peek(_, id) return store:peek(id) end
function conversations.context(_, id, options)
  if not histories.has(agents, id) then return store:context(id, options) end
  local messages, problem = histories.messages(agents, id)
  return messages and { messages = messages }, problem
end
local emitted, delivered, providers = {}, {}, {}
local function capture(payload) emitted[#emitted+1] = nefor.json.decode(payload) end
local function now() return "test" end
local settlements = require("libs.conversation-manager.settlement-ingress").new()
local manager = require("libs.conversation-manager.runtime").build{
  store=store, emit=capture, now=now, settlement_ingress=settlements,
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
local registered -- what the gate last said of its tools
local current -- the ID of the request that is being started
-- An ordinary table in place of a plugin. The requests are as the agent makes them.
local function table_client()
  return {
    stream = function(_, request)
      local value = { request_id = current }
      for key, field in pairs(request) do value[key] = field end
      record_write { body = value }
      return { cancel = function() end }
    end,
    models = function(_, reply) reply { models = {}, context_windows = {} } end,
  }
end
-- The real plugin of this kind, with the output of its program left to the test.
local function plugin(name, kind)
  nefor.spawn = function()
    return { write = function(_, line) return record_write(nefor.json.decode(line)) end }
  end
  return require(kind).start { name=name, base_url="http://unused" }
end
local function tell(name, kind, body)
  local side = providers[name]
  if not side then
    local client = kind == "table" and table_client() or plugin(name, kind)
    side = require("libs.compositors.provider").agent_side(name, client, { conversations=conversations })
    providers[name] = side
    if registered then side.handle(registered) end
  end
  current = body.request_id
  side.handle(body)
end
function _G.canonical_stock_install(build, specs, kind)
  return build(settlements, specs, kind, canonical_test_handle)
end
-- What the model reads of a conversation.
function _G.canonical_test_messages(conversation_id)
  return nefor.json.mark_array(assert(conversations:context(conversation_id)).messages)
end
-- `kind`: which provider answers, "openai" or "chatgpt" for a plugin, or "table".
function canonical_test_handle(source, body, kind, payload)
  if body.kind == "tool.register" then registered = body end
  emitted, delivered = {}, {}
  local env={type="event",from=source,ts="test",body=body}
  manager.receive_msg{origin=payload and "step" or source,payload=payload or nefor.json.encode(env)}
  histories.observe(agents, body)
  -- A node of an agent asks the provider itself.
  if body.kind=="conversation.compaction.prepare.request" or body.kind=="conversation.provider.invoke" then
    tell(body.provider, kind, body)
  end
  local cursor=1
  while cursor<=#emitted do
    local event=emitted[cursor]; cursor=cursor+1
    if event.body.kind=="conversation.provider.invoke" then
      tell(event.body.provider, kind, event.body)
    end
    assert(event.body.kind~="conversation.fact.rejected",nefor.json.encode(event.body))
    assert(event.body.kind~="conversation.query.rejected",nefor.json.encode(event.body))
  end
  return {events=nefor.json.mark_array(emitted),delivered=nefor.json.mark_array(delivered)}
end
