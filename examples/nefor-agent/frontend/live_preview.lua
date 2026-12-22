-- What the inspector shows of an agent while it works: its requests to the
-- provider, the answer as it streams, its tool calls and their output.
--
-- These messages come from several senders and name a request, not an actor: the
-- graph host (`mag`) asks for tools, and the config's own model node
-- (runtime/mag-stock-turn.lua) asks the provider. This file remembers which
-- running actor made each request, passes on what belongs to one, and copies only
-- the fields that are drawn: a request also carries the whole context and the
-- provider's options.
local run_bindings = require("libs.mag-run-bindings")
local graph = require("nefor.graph_protocol")
local provider = require("nefor.provider_protocol")
local tool = require("nefor.tool_protocol")
local replay = require("libs.sessions.replay")

local M = {}
local function text(v) return type(v) == "string" and v ~= "" end
local function present(v)
  return v ~= nil and not (nefor.json.is_null and nefor.json.is_null(v))
end

-- Whether a message that names a run and an actor names those of its request.
local function matches(owner, claimed)
  if claimed == nil then return true end
  if type(claimed) ~= "table" then return false end
  for _, key in ipairs { "session_id", "run_id", "run_scope", "actor_id", "capability_id" } do
    if claimed[key] ~= nil and claimed[key] ~= owner.identity[key] then return false end
  end
  return true
end

local provider_terminal = { completed = true, result = true, failed = true, error = true, interrupted = true }

-- Returns a function to call with every live message. It returns what the chat
-- should get, or nothing.
function M.new(providers, gate)
  local invoke_tool = tool.addressed(gate, tool.invoke).kind
  local runs, owners, bindings, session_id

  return function(entry, msg, active_session)
    if not replay.original_broadcast_step(entry) or msg.decoded.type ~= "event" then return end
    if session_id ~= active_session then
      runs, owners, bindings, session_id = {}, {}, run_bindings.new(), active_session
    end
    local b, kind, from = msg.body, msg.kind, msg.decoded.from
    if b.session_id ~= nil and b.session_id ~= session_id then return end
    local run = runs[b.run_id]
    if from == "mag" then
      if kind == graph.run_started.kind then
        if b.session_id == session_id and bindings.bind(b, from) and not run then
          runs[b.run_id] = { actors = {}, ids = {} }
        end
        return
      elseif kind == graph.actor_spawned.kind or kind == graph.actor_killed.kind then
        if run and run.actors and text(b.id) then run.actors[b.id] = kind == graph.actor_spawned.kind or nil end
        return
      elseif kind == graph.run_complete.kind or kind == graph.run_failed.kind then
        if run then
          run.actors = nil
          for id in pairs(run.ids or {}) do owners[id] = { closed = true } end
          run.ids = nil
        end
        return
      end
    end

    local is_provider = kind == provider.invoke_requested.kind
    if is_provider or kind == invoke_tool then
      local inv = b.invocation
      local id = b.id
      if is_provider then id = b.request_id end
      if not text(id) or owners[id] or type(inv) ~= "table"
          or inv.capability_id ~= id or not bindings.validate(inv, session_id) then return end
      run = runs[inv.run_id]
      if not run or not run.actors or not run.actors[inv.actor_id] then return end
      local identity = { run_id = inv.run_id, run_scope = inv.run_scope,
        actor_id = inv.actor_id, capability_id = id }
      local checked = { run_id = identity.run_id, run_scope = identity.run_scope,
        actor_id = identity.actor_id, capability_id = id, session_id = session_id, principal = inv.principal }
      if is_provider then
        if not text(b.provider) or providers[b.provider] ~= true or not text(b.conversation_id)
            or b.conversation_id ~= inv.conversation_id then return end
        run.ids[id] = true
        owners[id] = { run = run, identity = checked, provider = b.provider, conversation = b.conversation_id }
        return provider.invoke_requested { request_id = id, provider = b.provider,
          conversation_id = b.conversation_id, invocation = identity }
      end
      if b.from ~= inv.actor_id or not text(b.name) or type(b.args) ~= "table" then return end
      local slot = inv.tool_slot
      if type(slot) == "table" and text(slot.firing_id) and type(slot.index) == "number"
          and slot.index >= 1 and slot.index % 1 == 0 then
        identity.tool_slot = { firing_id = slot.firing_id, index = slot.index }
      end
      run.ids[id] = true
      owners[id] = { run = run, name = b.name, identity = checked }
      return { kind = kind, gate = gate, id = id, name = b.name, args = b.args, invocation = identity }
    end

    if kind == provider.event.kind and from == "conversation-manager" then
      local owner = owners[b.request_id]
      if not owner or owner.closed or not owner.run.actors[owner.identity.actor_id]
          or not bindings.validate(owner.identity, session_id)
          or not owner.provider or owner.provider ~= b.provider or owner.conversation ~= b.conversation_id
          or not matches(owner, b.invocation) then return end
      if provider_terminal[b.event] then owner.closed = true; return end
      local body = provider.event { request_id = b.request_id, provider = b.provider,
        conversation_id = b.conversation_id, event = b.event }
      if (b.event == "text_delta" or b.event == "reasoning_delta") and type(b.text) == "string" then
        body.text = b.text
      elseif b.event == "tool_call" and text(b.id) and text(b.name) then
        body.id, body.name, body.arguments = b.id, b.name, b.arguments
      else return end
      return body
    end

    if from == gate and (kind == tool.stream.kind or kind == tool.result.kind) then
      local owner = owners[b.id]
      if not owner or owner.closed or not owner.name or not owner.run.actors[owner.identity.actor_id]
          or not bindings.validate(owner.identity, session_id)
          or (b.name ~= nil and b.name ~= owner.name) then return end
      -- Natural gate echoes only require the outer ID. If an echo also carries
      -- provenance, it must not contradict that occurrence; never copy it.
      if not matches(owner, b.invocation) then return end
      if kind == tool.stream.kind then
        if not text(b.stream) or type(b.text) ~= "string" then return end
        return tool.stream { id = b.id, stream = b.stream, text = b.text }
      end
      owner.closed = true
      -- Forward the public settlement only, not the source's sideband fields.
      if type(b.error) == "string" then return tool.result { id = b.id, error = b.error } end
      if present(b.result) then return tool.result { id = b.id, result = b.result } end
      if present(b.output) then return tool.result { id = b.id, output = b.output } end
    end
  end
end

return M
