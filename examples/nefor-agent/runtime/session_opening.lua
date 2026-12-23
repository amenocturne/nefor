-- Open the session: a new one, or a saved one.
--
-- The rows of a saved session go on the bus first, and every actor reads them to know
-- what was said and done. They are history, so nobody acts on them. The session itself
-- opens later, when `open` is called: from then on what happens is written to its file.

-- `opts`: `saved_id` (nil for a new session), `request_id`, `resume_id`, and
--
--   validate(rows)     an error when the rows can't be a conversation
--   prepare_screen     takes the rows and builds what the chat will show of them
--
-- Returns `open`, which gives the id of the session, or nothing when it couldn't be
-- opened (the chat hears why), and `discard`, to let go of a saved one instead.
return function(sessions, opts)
  if not opts.saved_id then
    return function() return sessions.init_import(nil, opts.request_id, nil, opts.validate, opts.prepare_screen) end
  end
  local activate, discard
  local id, count, before = sessions.init_import(opts.saved_id, opts.request_id, opts.resume_id,
    opts.validate, opts.prepare_screen, function(start, let_go) activate, discard = start, let_go end)
  if count then
    nefor.bus.set_resumed_predicate(function(position)
      return position > before and position <= before + count
    end)
  end
  return function()
    if activate then activate() end
    return id
  end, discard
end
