-- Invoked by the actual private frontend's view function, in its process.
-- Compare semantic presentation, not clocks, widget ids, focus, or popups.
local saved_restore = false
return function(state)
  local entries, found = {}, false
  for _, e in ipairs(state.entries or {}) do
    if e.role == 'user' or e.role == 'assistant' then
      entries[#entries + 1] = { role = e.role, message_id = e.message_id, turn_id = e.turn_id, text = e.text }
      if type(e.text) == 'string' and e.text:find('Private file-only answer', 1, true) then found = true end
    end
  end
  if not found or state.replay_mode or state.resume_loading then return end
  local path = 'frontend-state.json'
  if os.getenv('NEFOR_FLOW_REOPEN') == '1' and not saved_restore and state.model == 'file-origin-model' then
    saved_restore = true
    path = 'restored-state.json'
  end
  local out = assert(io.open(path, 'w'))
  assert(out:write(nefor.json.encode({ session_id = state.session_id, conversation_id = state.conversation_id,
    provider = state.provider, model = state.model, reasoning_effort = state.reasoning_effort,
    entries = entries }), '\n'))
  assert(out:close())
end
