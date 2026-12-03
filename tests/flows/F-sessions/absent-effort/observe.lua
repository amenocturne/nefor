return function(update)
  return function(msg, state, ...)
    local next_state, effects = update(msg, state, ...)
    if msg.kind == 'chat.model.set_ack' and msg.selection_origin == 'session_history' then
      local out = assert(io.open('restored-selection.jsonl', 'a'))
      assert(out:write(nefor.json.encode({ provider = next_state.provider, model = next_state.model,
        reasoning_effort = next_state.reasoning_effort, before_effort = state.reasoning_effort,
        before_provider = state.provider, before_model = state.model }), '\n'))
      assert(out:close())
    end
    return next_state, effects
  end
end
