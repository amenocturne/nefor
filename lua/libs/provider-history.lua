-- Private ordered fold for one provider instance. Nothing here can send an
-- envelope, contact a backend, or read the manager actor's service.
local conversation = require('nefor.conversation_protocol')
local sessions = require('nefor.session_protocol')
local decode = require('core.json_decode').owned
local reducer = require('libs.conversation-manager')
local evidence = require('libs.conversation-manager.image-evidence')
local images = require('libs.conversation-manager.image-occurrences')
local projection = require('libs.conversation-manager.projection')
local replay = require('libs.sessions.replay')

local M = {}

function M.new(opts)
  local store = reducer.new()
  local media = images.new(function(id) return store:peek(id) end)
  local classify = evidence.reader()
  local imported_opening = opts and opts.import_opening
  local active, pending_opening, fault

  local function reset()
    store = reducer.new()
    media:reset()
    fault = nil
  end

  local function rejected(err)
    if err and not fault then fault = err end
  end

  local function observe(entry)
    local env
    if entry.historical then env = evidence.saved(entry.payload or '') else env = decode(entry.payload or '') end
    if type(env) ~= 'table' or type(env.body) ~= 'table' then return end
    local body = env.body
    local historical = entry.historical
    local lane, control = classify(entry, env)
    if entry.historical and not imported_opening then return end
    if control == sessions.session_start.kind and not historical then
      if not imported_opening or body.resume_id ~= imported_opening then reset() end
      imported_opening = nil
      active, pending_opening = body, body.from_resume and body or nil
      return
    end
    if control == sessions.session_end.kind and not historical and replay.same_session(active, body) then
      imported_opening, active, pending_opening = nil, nil, nil
      reset()
      return
    end
    if not historical and (control == sessions.resume_ended.kind or control == sessions.transition_failed.kind)
        and replay.retires_opening(pending_opening, body) then
      pending_opening = nil
      if control == sessions.transition_failed.kind then
        rejected({ code = 'provider_history_opening_failed' })
      end
      return
    end
    if not replay.broadcast_step(entry) or env.type ~= 'event' then return end
    if not entry.historical and not active then return end

    local _, observation_error = media:observe(lane, body, env.from)
    -- An invalid attempt is not an accepted fact. Failure to resolve an
    -- authenticated acceptance below, on the other hand, poisons this fold.
    if body.kind == conversation.fact_rejected.kind then
      if env.from == 'conversation-manager' then rejected(media:reject(lane, body)) end
    elseif body.kind == conversation.fact_recorded.kind then
      -- Older admitted logs have receipt-free facts without a manager sender.
      -- Neither live facts nor image receipts inherit that compatibility rule.
      if env.from ~= 'conversation-manager' and (not historical or images.has_acceptance(body)) then return end
      local event, resolution_error, commit = media:resolve(lane, body)
      if not event then rejected(resolution_error or observation_error or { code = 'unresolved_recorded_fact' }); return end
      local value, apply_error = store:apply_recorded(event)
      if not value then rejected(apply_error or { code = 'unapplied_recorded_fact' }); return end
      if commit then commit() end
    end
  end

  return {
    observe = observe,
    fault = function() return fault end,
    context = function(_, id, options)
      if fault then return nil, fault end
      return projection.context(store:peek(id), options)
    end,
    conversation = function(_, id)
      if fault then return nil, fault end
      return projection.conversation(store:peek(id))
    end,
    accepted_compaction = function(_, id, request_id, sequence)
      if fault then return nil, fault end
      return projection.accepted_compaction(store:peek(id), request_id, sequence)
    end,
  }
end

return M
