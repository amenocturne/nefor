-- Invoked by the actual private frontend's view function, in its process.
-- Compare semantic presentation, not clocks, widget ids, focus, or popups.
return function(state)
  if state.pending or state.in_flight or state.replay_mode or not state.conversation_id then return end
  local entries, found = {}, false
  for _, e in ipairs(state.entries or {}) do
    if e.message_id and (e.role == 'user' or e.role == 'assistant') then
      entries[#entries + 1] = { role = e.role, message_id = e.message_id, turn_id = e.turn_id, text = e.text }
      if e.text == 'Private file-only answer' then found = true end
    end
  end
  if not found then return end
  local out = assert(io.open('frontend-state.json', 'w'))
  assert(out:write(nefor.json.encode({ session_id = state.session_id, conversation_id = state.conversation_id,
    provider = state.provider, model = state.model, reasoning_effort = state.reasoning_effort,
    entries = entries }), '\n'))
  assert(out:close())
end
