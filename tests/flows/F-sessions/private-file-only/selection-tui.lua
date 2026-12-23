-- Record the actual reducer's input and output on each delivery, before any
-- later event can hide a transient rollback. Do not modify state or effects.
return function(update)
  local provider = 'mock-plugin'
  local restored = false
  return function(msg, state, ...)
    local next_state, effects = update(msg, state, ...)
    if msg.kind == 'chat.model.set_ack' or (msg.kind == 'chat.reasoning.set_ack' and msg.provider == 'stale-provider') then
      local pending = state.pending_model_selection
      local out = assert(io.open('selection-deliveries.jsonl', 'a'))
      assert(out:write(nefor.json.encode({ kind = msg.kind, source = msg._event_source, origin = msg.selection_origin,
        ack_effort = msg.reasoning_effort or msg.effort, ack_provider = msg.provider, ack_model = msg.model, ack_session = msg.session_id, ack_resume = msg.resume_id,
        session = next_state.session_id, provider = next_state.provider, model = next_state.model, effort = next_state.reasoning_effort,
        before_model = state.model, pending_model = pending and pending.model,
        pending_provider = pending and pending.provider, settled = next_state.pending_model_selection == nil }), '\n'))
      assert(out:close())
      if msg._event_source == 'agentic-loop' and msg.selection_origin == 'session_history' and not restored then
        restored = true
        local file = assert(io.open('restore-received.tmp', 'w'))
        assert(file:write(msg.session_id, '\n', msg.resume_id or '', '\n'))
        assert(file:close())
        assert(os.rename('restore-received.tmp', 'restore-received'))
      elseif msg._event_source == provider and msg.model == 'explicit-user-model' and pending then
        local file = assert(io.open('selection-received', 'w'))
        assert(file:close())
      end
    end
    return next_state, effects
  end
end
