local action = require("nefor.action_protocol")
local native = require("nefor.tool_protocol")
local engine = require("nefor.engine_protocol")
local ncp = require("nefor.ncp_protocol")
local contracts = require("libs.actions.contracts")
local transport = require("libs.actions.client")
local envelope = require("core.envelope")
local event = require("core.event")
local M = {}

function M.new(opts)
  local name, on_loss = assert(opts.name), assert(opts.on_loss)
  local peers, pending, used = {}, {}, {}

  local function publish(entry, message, fields)
    fields.id, fields.caller = entry.id, entry.caller
    return envelope.checked_emit_as(name, nil, message(fields))
  end

  local function settle(entry, fields)
    pending[entry.id] = nil
    if entry.detached then return end
    if publish(entry, action.result, fields) then return end
    if not publish(entry, action.result, {
      error = "Capability response publication failed; prior effects are unknown",
      error_code = "output_rejected",
    }) then
      on_loss(entry.peer, "Capability response authority unavailable; accepted outcomes are unknown")
    end
  end

  local function cancel(entry)
    if entry.detached then return end
    -- Detaching a waiter neither rolls back file/Git effects nor confirms
    -- that a running process stopped. Keep the native obligation until reply.
    entry.detached = true
    if entry.cancellable and not peers[entry.peer].client.cancel(entry.id) then
      on_loss(entry.peer, "Capability cancellation publication failed; accepted outcomes are unknown")
    end
  end

  local function receive(entry, before_attachment)
    if before_attachment or entry.replay then return end
    local ev = event.decode(entry)
    if not ev or ev.decoded.replay then return end
    local env, body = ev.decoded, ev.body
    if body.kind == action.request.kind and body.executor == name then
      local id = body.id
      if type(id) ~= "string" or id == "" or used[id] then return end
      used[id] = true
      local entry = { id = id, caller = env.from }
      local spec, err = contracts.validate(body.operation, body.args)
      if not spec then return settle(entry, { error = err }) end
      local peer = peers[spec.peer]
      entry.peer, entry.cancellable = spec.peer, spec.cancellable
      if not peer or not peer.live then return settle(entry, { error = "Action backend is not ready" }) end
      pending[id] = entry
      if not peer.client.invoke(id, body.operation, body.args) then
        settle(entry, { error = "Capability invocation publication failed; prior effects are unknown" })
      end
    elseif body.kind == action.cancel.kind and body.executor == name then
      local entry = pending[body.id]
      if entry and entry.caller == env.from then cancel(entry) end
    elseif env.from == "engine" then
      if body.kind == engine.plugin_transport_failed.kind or body.kind == engine.plugin_delivery_lost.kind then
        if not peers[body.plugin] then return end
        peers[body.plugin].live = false
        for _, entry in pairs(pending) do
          if entry.peer == body.plugin then
            settle(entry, { error = "Capability delivery failed; accepted outcomes are unknown" })
          end
        end
        on_loss(body.plugin, "Capability delivery failed; accepted outcomes are unknown")
      elseif body.kind == ncp.delivery_failed.kind and peers[body.peer] then
        local invoke = native.addressed(body.peer, native.capability_invoke).kind
        local recognized = body.extent == "none" and #(body.correlations or {}) > 0
        for _, correlation in ipairs(body.correlations or {}) do
          if correlation.kind ~= invoke then
            recognized = false
          elseif body.extent == "none" then
            local entry = pending[correlation.id]
            if entry and entry.peer == body.peer then
              settle(entry, { error = "Invocation was not delivered; earlier effects are unknown" })
            end
          end
        end
        if not recognized then on_loss(body.peer, "Capability delivery failed; accepted outcomes are unknown") end
      end
    end
  end

  local function bind_peer(peer)
    assert(not peers[peer], "Action backend already bound: " .. peer)
    local backend = { client = transport.new(peer), live = false }
    peers[peer] = backend
    return function(envs)
      for _, env in ipairs(envs) do
        local body = env.body
        if type(body) == "table" then
          local entry = pending[body.id]
          if body.kind == native.capability_result.kind then
            if entry and entry.peer == peer then
              settle(entry, { output = body.output, error = body.error })
            end
          elseif body.kind == native.capability_stream.kind then
            if entry and entry.peer == peer and not entry.detached and not publish(entry, action.stream, {
              stream = body.stream, text = body.text, skipped_bytes = body.skipped_bytes,
            }) then
              if entry.cancellable and not backend.client.cancel(entry.id) then
                on_loss(peer, "Capability cancellation publication failed; accepted outcomes are unknown")
              end
              settle(entry, { error_code = "output_rejected",
                error = "Capability stream publication failed; prior effects are unknown" })
            end
          else
            if body.kind == peer .. ".hello" then backend.live = true end
            envelope.emit_as(peer, nil, body)
          end
        end
      end
    end
  end

  return { name = name, receive_msg = receive, bind_peer = bind_peer }
end

return M
