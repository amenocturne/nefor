local action = require("nefor.action_protocol")
local native = require("nefor.tool_protocol")
local engine = require("nefor.engine_protocol")
local contracts = require("libs.actions.contracts")
local transport = require("libs.actions.client")
local envelope = require("core.envelope")
local event = require("core.event")
local model_context = require("libs.model-context")
local private_replies = require("libs.actions.private-replies")
local M = {}

function M.new(opts)
  local name, on_loss = assert(opts.name), assert(opts.on_loss)
  local peers, callers, private = {}, {}, {}
  local drain_handler = opts.on_drain_terminal
  local register_terminal = nefor.engine.on_action_drain_terminal

  local function publish(entry, message, fields)
    fields.id, fields.caller = entry.id, entry.caller
    return envelope.checked_emit_as(name, nil, message(fields))
  end

  local function remove(entry)
    entry.backend.pending[entry.native_id] = nil
    local active = callers[entry.caller]
    active[entry.id] = nil
    if not next(active) then callers[entry.caller] = nil end
  end

  local function retire(entry)
    if entry.registration then entry.backend.client.retire(entry.registration) end
  end

  local function retire_unresolved(entry)
    -- Cancellation/detachment removes a waiter, not an accepted native effect.
    if entry.registration and not entry.registration.drain then retire(entry) end
  end

  local function reply(entry, fields)
    if entry.private then
      fields.id, fields.caller = entry.id, entry.caller
      fields = action.result(fields)
      if entry.private.finish(entry.slot, fields) or entry.private.finish(entry.slot, action.result {
        id = entry.id, caller = entry.caller,
        error = "Capability response publication failed; prior effects are unknown",
        error_code = "output_rejected",
      }) then return true end
      entry.private.fail(entry.slot)
      return false
    end
    if publish(entry, action.result, fields) then return true, true end
    return publish(entry, action.result, {
      error = "Capability response publication failed; prior effects are unknown",
      error_code = "output_rejected",
    })
  end

  local function terminal(entry, fields, native_terminal)
    if entry.native_id then remove(entry) end
    local published, primary = reply(entry, fields)
    if native_terminal and primary then retire(entry) else retire_unresolved(entry) end
    return published
  end

  local function response_lost(entry)
    on_loss(entry.peer, "Capability response authority unavailable; accepted outcomes are unknown")
  end

  local function settle(entry, fields, native_terminal)
    if not terminal(entry, fields, native_terminal) then response_lost(entry) end
  end

  local function lose(peer, backend, message)
    if backend.state == "lost" then return end
    backend.state = "lost"
    local unpublished = false
    for _, entry in pairs(backend.pending) do
      remove(entry)
      retire_unresolved(entry)
      if not reply(entry, { error = message, error_code = entry.root_query and "backend_unavailable" or nil }) then
        unpublished = true
      end
    end
    if unpublished or not (opts.settle_loss and opts.settle_loss(peer)) then
      on_loss(peer, message)
    end
  end

  local function unavailable(fault)
    return nefor.engine.error_kind and nefor.engine.error_kind(fault) == "unavailable"
  end

  local function cancel_native(entry)
    if not entry.cancellable then return true end
    local ok, fault = entry.backend.client.cancel(entry.native_id)
    if ok then return true end
    local message = "Capability cancellation publication failed; accepted outcomes are unknown"
    if unavailable(fault) then lose(entry.peer, entry.backend, message)
    else on_loss(entry.peer, message) end
    return false
  end

  local function detach_caller(caller)
    local active = callers[caller]
    if not active then return end
    -- Detach every waiter before attempting cancellation: a delivery failure
    -- can settle the backend's remaining pending work synchronously.
    local detached = {}
    for _, entry in pairs(active) do
      remove(entry)
      retire_unresolved(entry)
      detached[#detached + 1] = entry
    end
    for _, entry in ipairs(detached) do
      if entry.peer ~= caller and entry.backend.state == "live" then cancel_native(entry) end
    end
  end

  local function receive(raw, before_attachment)
    local ev = event.decode(raw)
    if not ev or ev.decoded.type ~= "event" or (raw.target ~= nil and raw.target ~= name) then return end
    local env, body = ev.decoded, ev.body
    if raw.origin == "step" and raw.historical then return end
    if before_attachment then return end
    if raw.origin == "engine" and env.from == "engine" then
      local disconnected = body.kind == engine.plugin_transport_failed.kind
        or body.kind == engine.plugin_process_terminated.kind
      if disconnected then detach_caller(body.plugin) end
      -- Dropped deliveries can invalidate a backend's outcomes without
      -- disconnecting a requester.
      if disconnected or body.kind == engine.plugin_delivery_lost.kind then
        local backend = peers[body.plugin]
        if backend then lose(body.plugin, backend, "Capability backend lost; accepted outcomes are unknown") end
      end
      return
    end
    if raw.origin ~= "step" or body.executor ~= name then return end
    local id, caller = body.id, env.from
    if type(id) ~= "string" or id == "" or type(caller) ~= "string" or caller == "" then return end
    local active = callers[caller]
    local existing = active and active[id]
    if body.kind == action.request.kind then
      -- A producer can reuse an id after settlement or cancellation, but
      -- cannot replace an outstanding request. Native replies use a fresh id.
      if existing then return end
      local entry = { id = id, caller = caller }
      if private[caller] then
        entry.private = private[caller]
        if body.operation ~= "read_file" then return end
        entry.slot = entry.private.claim(raw, id)
        if not entry.slot then return end
      end
      local spec, err = contracts.validate(body.operation, body.args)
      if not spec then return settle(entry, { error = err }) end
      local backend = peers[spec.peer]
      entry.peer, entry.backend, entry.cancellable = spec.peer, backend, spec.cancellable
      entry.root_query = body.operation == "git_worktree_root"
      if not backend or backend.state ~= "live" then
        return settle(entry, { error = "Action backend is not ready",
          error_code = entry.root_query and "backend_unavailable" or nil })
      end
      entry.native_id = envelope.next_id("native-action")
      entry.image_reference = body.operation == "read_image" and body.image_reference == true
      if not active then active = {}; callers[caller] = active end
      active[id] = entry
      backend.pending[entry.native_id] = entry
      -- Private replies never produce a canonical action.result. Embedded
      -- Lua has no detached drain and keeps the ordinary directed path.
      -- The engine binds the reply to this connection and matches only these
      -- exact fields; it interprets nothing else.
      local function invoke()
        -- A held request can be cancelled or lose its backend while it waits.
        local waiting = callers[caller]
        if not waiting or waiting[id] ~= entry or backend.state ~= "live" then return end
        local scope
        if not entry.private and nefor.engine.deliver_action then
          scope = { owner = name, id = entry.native_id,
            matches = { { pointer = "/kind", value = native.capability_result.kind },
                        { pointer = "/id", value = entry.native_id } },
            drain = drain_handler ~= nil and register_terminal ~= nil
              and (not opts.drain_peer or opts.drain_peer(spec.peer) == true) }
        end
        local ok, fault, delivered = backend.client.invoke(entry.native_id, body.operation, body.args, scope)
        if ok then
          entry.registration = scope
          if opts.on_dispatch then opts.on_dispatch(env) end
        else
          local message = "Capability invocation publication failed; prior effects are unknown"
          if delivered and unavailable(fault) then lose(spec.peer, backend, message)
          else settle(entry, { error = message }) end
        end
      end
      -- Composition may finish work that must precede the effect (instruction
      -- scope) before the native call. Root queries serve that work and never wait.
      if opts.before_dispatch and not entry.root_query then
        local in_hook, proceeded = true, false
        local function proceed()
          if proceeded then return end
          proceeded = true
          if not in_hook then invoke() end
        end
        local ok, hook_err = pcall(opts.before_dispatch, env, proceed)
        in_hook = false
        if not ok then nefor.log.warn("Actions: before_dispatch failed", { error = tostring(hook_err) }) end
        -- Keep a synchronous invocation outside the hook's error handler.
        if proceeded then invoke()
        elseif not ok then proceed() end
      else
        invoke()
      end
    elseif body.kind == action.cancel.kind and existing and not existing.private then
      -- Dropping the waiter neither rolls back file/Git effects nor confirms
      -- that a running process stopped. Late replies have no waiter.
      remove(existing)
      retire_unresolved(existing)
      cancel_native(existing)
    end
  end

  -- The same result fields for a live reply and for one captured at cutoff.
  local function result_fields(entry, body)
    local fields = { output = body.output, error = body.error }
    if entry.image_reference and not native.has_error(body) and model_context.is_image_media(body.output) then
      fields.image_occurrence = envelope.uuid_lite()
    end
    return fields
  end

  local function bind_peer(peer)
    assert(not peers[peer], "Action backend already bound: " .. peer)
    local backend = { client = transport.new(peer), state = "starting", pending = {} }
    peers[peer] = backend
    return function(envs)
      for _, env in ipairs(envs) do
        local body = env.body
        if type(body) == "table" then
          local entry = backend.pending[body.id]
          if body.kind == native.capability_result.kind then
            if entry then settle(entry, result_fields(entry, body), true) end
          elseif body.kind == native.capability_stream.kind then
            if entry and entry.private then
              settle(entry, { error_code = "output_rejected", error = "Unexpected stream from read capability" })
            elseif entry and not publish(entry, action.stream, {
              stream = body.stream, text = body.text, skipped_bytes = body.skipped_bytes,
            }) then
              local replied = terminal(entry, { error_code = "output_rejected",
                error = "Capability stream publication failed; prior effects are unknown" })
              -- Cancellation failure already reports loss, even if the reply also failed.
              if cancel_native(entry) and not replied then response_lost(entry) end
            end
          else
            if body.kind == peer .. ".goodbye" then
              lose(peer, backend, "Capability backend stopped; accepted outcomes are unknown")
              envelope.emit_as(peer, nil, body)
            elseif body.kind == peer .. ".hello" then
              if backend.state ~= "lost" then
                backend.state = "live"
                envelope.emit_as(peer, nil, body)
              end
            else
              envelope.emit_as(peer, nil, body)
            end
          end
        end
      end
    end
  end

  if drain_handler and register_terminal then
    register_terminal(name, function(id, peer, line)
      local backend = peers[peer]
      local entry = backend and backend.pending[id]
      local registration = entry and entry.registration
      if not registration or not registration.drain or registration.id ~= id then return end
      local ok, frame = pcall(nefor.json.decode, line)
      local body = ok and type(frame) == "table" and frame.body
      if type(body) ~= "table" or body.kind ~= native.capability_result.kind or body.id ~= id then return end
      -- This waiter is consumed without native retirement, ordinary reply,
      -- or loss handling. The scoped append is a separate authority.
      remove(entry)
      if drain_handler(entry.caller, peer, body) ~= true then return end
      local fields = result_fields(entry, body)
      fields.id, fields.caller = entry.id, entry.caller
      local encoded, row = pcall(nefor.json.encode, {
        type = "event", from = name, ts = nefor.engine.now(), body = action.result(fields),
      })
      if not encoded then return end
      return function(position)
        if opts.on_drain_receipt then opts.on_drain_receipt(position) end
      end, row
    end)
  end

  local function private_reply_binding(requester)
    assert(not private[requester], "Action private requester already bound")
    local binding = private_replies.new(name, requester)
    private[requester] = binding
    return { request = binding.request, detach = binding.detach, take = binding.take }
  end

  return { name = name, receive_msg = receive, bind_peer = bind_peer, private_reply_binding = private_reply_binding }
end

return M
