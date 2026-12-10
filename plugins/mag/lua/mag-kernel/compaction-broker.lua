-- Cross-process command ownership only. The manager remains the sole memory owner.
local conversation_protocol = require("nefor.conversation_protocol")
local image_media = require("nefor.image_media")
local uuid_lite = require("core.envelope").uuid_lite
local M = {}
local commands = {
  prepare = conversation_protocol.compaction_prepare_request,
  read = conversation_protocol.context_request,
  append_notice = conversation_protocol.context_notice_append,
  bind_notice = conversation_protocol.context_notice_bind,
  acknowledge_notice = conversation_protocol.context_notice_acknowledge,
  request_compaction = conversation_protocol.context_compact_request,
  cancel_compaction = conversation_protocol.context_compact_cancel,
}
local function copy(t)
  local out = {}; for k, v in pairs(t or {}) do out[k] = v end; return out
end
local function ok(value) return { kind = "Ok", value = value } end
local function failure(code, context, message)
  return { kind = "Error", error = { code = code, context = context, message = message } }
end
local function equal(a, b)
  if type(a) ~= type(b) then return false end
  if type(a) ~= "table" then return a == b end
  for k, v in pairs(a) do if not equal(v, b[k]) then return false end end
  for k in pairs(b) do if a[k] == nil then return false end end
  return true
end
function M.new(opts)
  local pending, writes, queue, watermarks, cancellations = {}, {}, {}, {}, {}
  local serial = 0
  local broker = {}
  local watchers = {}
  local function cancel_watch(watch)
    if not watchers[watch] then return end
    watchers[watch] = nil
    for id in pairs(watch.ids) do
      local w = writes[id]
      if w and w.watch == watch then w.watch = nil end
    end
    local aborted = pcall(watch.abort)
    if not aborted and opts.observer_failed then pcall(opts.observer_failed) end
  end

  local function abort_watches(owner)
    local selected = {}
    for watch in pairs(watchers) do
      if owner == nil or rawequal(owner, watch.owner) then selected[#selected + 1] = watch end
    end
    for _, watch in ipairs(selected) do cancel_watch(watch) end
  end

  -- A post-emission observer may only bind to known writes that are still
  -- pending. It is not a barrier and does not change write settlement.
  function broker.watch_feedback(owner, event_ids, receipt, abort, keep_for_writer)
    if #event_ids == 0 or #event_ids > 64 then return end
    local ids, conversation_id = {}, nil
    for _, id in ipairs(event_ids) do
      local w = writes[id]
      if not w or w.status ~= "pending" or w.watch or ids[id] then return end
      if conversation_id and conversation_id ~= w.conversation_id then return end
      conversation_id, ids[id] = w.conversation_id, true
    end
    local watch = { owner = owner, ids = ids, receipt = receipt, abort = abort,
      keep_for_writer = keep_for_writer == true, exact_ids = copy(event_ids), conversation_id = conversation_id }

    watchers[watch] = true
    for id in pairs(ids) do writes[id].watch = watch end
    return function() cancel_watch(watch) end
  end
  local function settle(id, outcome)
    local p = pending[id]
    if not p then return end
    pending[id] = nil
    if p.op == "cancel_compaction" and cancellations[p.args.request_id] == id then
      cancellations[p.args.request_id] = nil
    end
    queue[#queue + 1] = { id = id, owner = p.owner, firing_id = p.firing_id, done = p.done, outcome = outcome }
  end
  local function check_barriers()
    local ready = {}
    for id, p in pairs(pending) do
      if p.op == "barrier" then
        local waiting, rejected = false, nil
        for event_id in pairs(p.captured) do
          local w = writes[event_id]
          if w.status == "pending" then waiting = true end
          if w.status == "rejected" then rejected = w.error end
        end
        if not waiting then
          if rejected then ready[id] = failure(rejected.code, rejected.context)
          else ready[id] = ok({ watermark = watermarks[p.args.conversation_id] or 0 }) end
        end
      end
    end
    for id, value in pairs(ready) do settle(id, value) end
    local needed = {}
    for _, p in pairs(pending) do
      for event_id in pairs(p.captured or {}) do needed[event_id] = true end
    end
    for event_id, w in pairs(writes) do
      if w.status == "accepted" and not needed[event_id] then writes[event_id] = nil end
    end
  end
  function broker.emit(fact)
    assert(type(fact.event_id) == "string", "canonical write needs event_id")
    writes[fact.event_id] = writes[fact.event_id] or { conversation_id = fact.conversation_id, status = "pending" }
    local image = fact.kind == "tool_result_recorded" and fact.result
    -- An inline image's source is this append; a routed image must keep its
    -- existing action occurrence and pass the manager's route validation.
    local image_append_id = image_media.is_image_media(image) and image.occurrence == nil and uuid_lite() or nil
    opts.emit(conversation_protocol.fact_append { fact = fact, image_append_id = image_append_id })
  end
  function broker.facet(owner)
    local facet = {}
    local function register(op, args, done)
      assert(type(done) == "function", "compaction command needs continuation")
      serial = serial + 1
      local id = opts.scope .. "/command-" .. serial
      local input = copy(args)
      -- The native operation ID remains on the wire; the cancellation handle
      -- has a fresh identity so detaching it cannot affect a queued generation.
      if op == "cancel_compaction" then
        local request_id = input.request_id
        pending[request_id] = nil
        for _, entry in ipairs(queue) do
          if entry.id == request_id then entry.done = nil end
        end
        local previous = cancellations[request_id]
        if previous then settle(previous, failure("compaction_cancel_superseded")) end
        cancellations[request_id] = id
      end
      -- The continuation resumes the owner in the firing that registered it.
      pending[id] = { op = op, args = input, done = done, owner = owner,
        firing_id = opts.firing and opts.firing(owner) or nil }
      if op == "barrier" then
        local captured = {}
        for event_id, w in pairs(writes) do
          if w.conversation_id == input.conversation_id then captured[event_id] = true end
        end
        pending[id].captured = captured
        check_barriers()
      else
        if op == "append_notice" or op == "bind_notice" or op == "acknowledge_notice" then input.command_id = id
        elseif op ~= "cancel_compaction" then input.request_id = id end
        if op == "read" then
          local selected, selected_ids, selected_array = {}, {}, {}
          for watch in pairs(watchers) do
            if watch.keep_for_writer and not watch.carrier and not next(watch.ids)
                and watch.owner == owner and watch.conversation_id == input.conversation_id
                and #selected_array + #watch.exact_ids <= 64 then
              selected[#selected + 1] = watch
              for _, event_id in ipairs(watch.exact_ids) do
                if not selected_ids[event_id] then
                  selected_ids[event_id] = true
                  selected_array[#selected_array + 1] = event_id
                end
              end
            end
          end
          if #selected_array > 0 then
            for _, watch in ipairs(selected) do watch.carrier = id end
            pending[id].writer_event_ids = selected_ids
            -- Example agent consumes this hint from the native wire only; manager
            -- queries do not publish or depend on it.
            table.sort(selected_array)
            input.writer_event_ids = selected_array
          end
        end
        opts.emit(commands[op](input))
      end
      return { id = id }
    end
    for op in pairs(commands) do facet[op] = function(args, done) return register(op, args, done) end end
    facet.barrier = function(args, done) return register("barrier", args, done) end
    facet.detach = function(handle)
      if not handle then return end
      local p = pending[handle.id]
      if p and p.op == "cancel_compaction" and cancellations[p.args.request_id] == handle.id then
        cancellations[p.args.request_id] = nil
      end
      pending[handle.id] = nil
      for _, entry in ipairs(queue) do if entry.id == handle.id then entry.done = nil end end
    end
    return facet
  end
  function broker.detach_owner(owner)
    for id, p in pairs(pending) do
      if p.owner == owner then
        pending[id] = nil
        if p.op == "cancel_compaction" and cancellations[p.args.request_id] == id then
          cancellations[p.args.request_id] = nil
        end
        if p.op == "request_compaction" then
          opts.emit(conversation_protocol.context_compact_cancel { request_id = id,
            conversation_id = p.args.conversation_id, reason = "Consumer detached" })
        end
      end
    end
    for _, entry in ipairs(queue) do if entry.owner == owner then entry.done = nil end end
    abort_watches(owner)
  end
  function broker.interrupt(reason)
    for _, entry in ipairs(queue) do entry.outcome = failure("compaction_interrupted", { reason = reason }) end
    local ids = {}
    for id in pairs(pending) do ids[#ids + 1] = id end
    for _, id in ipairs(ids) do
      local p = pending[id]
      if p and p.op == "request_compaction" then
        opts.emit(conversation_protocol.context_compact_cancel { request_id = id,
          conversation_id = p.args.conversation_id, reason = reason })
      end
      if p then settle(id, failure("compaction_interrupted", { reason = reason })) end
    end
    abort_watches(nil)
  end
  function broker.pump()
    while #queue > 0 do
      local entry = table.remove(queue, 1)
      if entry.done and opts.live(entry.owner) then
        local done, outcome = entry.done, entry.outcome
        opts.resume(entry.owner, entry.firing_id, function() return done(outcome) end)
      end
    end
  end
  function broker.event(source, body)
    local kind = body.kind
    if source ~= "conversation-manager" and kind ~= conversation_protocol.compaction_prepared.kind then return false end
    local event = body.event
    if kind == conversation_protocol.fact_recorded.kind or kind == conversation_protocol.fact_rejected.kind then
      local event_id = event and event.event_id or body.event_id
      local w = writes[event_id]
      if w and w.status == "pending" and w.conversation_id == (event and event.conversation_id or body.conversation_id) then
        if kind == conversation_protocol.fact_recorded.kind then
          w.status = "accepted"
          watermarks[w.conversation_id] = math.max(watermarks[w.conversation_id] or 0, event.sequence or 0)
        else w.status = "rejected"; w.error = body end
        local watch = w.watch
        if watch then w.watch, watch.ids[event_id] = nil, nil end
        check_barriers()
        if watch then
          local delivered = pcall(watch.receipt, body)
          if not delivered then
            cancel_watch(watch)
            if opts.observer_failed then pcall(opts.observer_failed) end
          elseif not next(watch.ids) and not watch.keep_for_writer then
            watchers[watch] = nil
          end
        end
      end
      if kind == conversation_protocol.fact_rejected.kind then return w ~= nil end
      if not event or (event.kind ~= "context_compaction_completed" and event.kind ~= "context_compaction_failed") then return w ~= nil end
      local p = pending[event.request_id]
      if not p or (p.op ~= "request_compaction" and p.op ~= "cancel_compaction") then return false end
      for _, field in ipairs({ "conversation_id", "epoch_id", "history_id", "provider", "model" }) do
        if p.args[field] ~= nil and not equal(p.args[field], event[field]) then return false end
      end
      if p.op == "cancel_compaction" then return true end -- explicit cancelled receipt settles cancellation
      if event.kind == "context_compaction_completed" then
        settle(event.request_id, ok({ status = "compacted", request_id = event.request_id,
          epoch_id = event.request_id, sequence = event.sequence }))
      else settle(event.request_id, { kind = "Error", error = event.error or { code = "compaction_failed" } }) end
      return true
    end
    local id = body.command_id or body.request_id
    if kind == conversation_protocol.context_compact_cancelled.kind or kind == conversation_protocol.context_compact_rejected.kind then
      id = cancellations[body.request_id] or id
    end
    local p = pending[id]
    if not p then return false end
    if body.conversation_id and body.conversation_id ~= p.args.conversation_id then return false end
    if body.command_id and p.args.request_id and body.request_id ~= p.args.request_id then return false end
    if kind == conversation_protocol.context_snapshot.kind and body.conversation_id ~= p.args.conversation_id then return false end
    if kind == conversation_protocol.context_notice_accepted.kind then
      if body.conversation_id ~= p.args.conversation_id or type(body.receipt) ~= "table" then return false end
      for _, field in ipairs({ "notice_id", "epoch_id" }) do
        if p.args[field] ~= nil and p.args[field] ~= body.receipt[field] then return false end
      end
    end
    if kind == conversation_protocol.compaction_prepared.kind then
      if p.op ~= "prepare" or source ~= p.args.provider or body.provider ~= p.args.provider
          or type(body.outcome) ~= "table" then return false end
      if body.outcome.kind == "Ready" then settle(id, ok(body.outcome))
      elseif body.outcome.kind == "Error" then settle(id, body.outcome) end
    elseif source ~= "conversation-manager" then return false
    elseif kind == conversation_protocol.query_rejected.kind then settle(id, failure(body.code, body.context, body.message))
    elseif kind == conversation_protocol.context_snapshot.kind and p.op == "read" then
      if not body.found or type(body.context) ~= "table" then settle(id, failure("conversation_not_found"))
      elseif (body.context.watermark or 0) < (p.args.min_watermark or 0) then settle(id, failure("conversation_watermark_stale"))
      else
        local evidence = body.writer_flush_receipts
        if p.writer_event_ids and opts.writer_evidence and type(evidence) == "table" and #evidence <= 64 then
          for _, row in ipairs(evidence) do
            if type(row) == "table" and type(row.event_id) == "string" and p.writer_event_ids[row.event_id] then
              pcall(opts.writer_evidence, row)
            end
          end
        end
        local view = copy(body.context); view.context = body.context
        settle(id, ok(view))
      end
    elseif kind == conversation_protocol.context_notice_accepted.kind and p.op:match("notice$") then
      local operations = { append_notice = "context_notice_appended", bind_notice = "context_notice_included", acknowledge_notice = "context_notice_delivered" }
      if body.operation == operations[p.op] then settle(id, ok(body.receipt)) end
    elseif kind == conversation_protocol.context_notice_rejected.kind and p.op:match("notice$") then settle(id, failure(body.code))
    elseif kind == conversation_protocol.context_compact_rejected.kind and (p.op == "request_compaction" or p.op == "cancel_compaction") then settle(id, failure(body.code, body.context))
    elseif kind == conversation_protocol.context_compact_cancelled.kind and p.op == "cancel_compaction" then settle(id, ok(body))
    elseif kind ~= conversation_protocol.context_compact_accepted.kind then return false end
    return true
  end
  return broker
end
return M
