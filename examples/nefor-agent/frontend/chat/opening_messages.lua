-- Messages the frontend sends its own chat while a session opens. They never
-- go on the bus.
return {
  -- The programs the start still waits for (frontend/startup.lua).
  waiting_for = "frontend.waiting_for",
  -- A saved session, read back (frontend/saved_session.lua).
  saved_conversation = "saved_conversation",
  saved_in_order = "frontend.saved_in_order",
  saved_notice = "frontend.saved_notice",
  saved_runs = "frontend.saved_runs",
  -- A session that doesn't open (frontend/session.lua): in its own
  -- engine, and before leaving the session on screen for it.
  session_rejected = "frontend.session_rejected",
  switch_refused = "frontend.switch_refused",
}
