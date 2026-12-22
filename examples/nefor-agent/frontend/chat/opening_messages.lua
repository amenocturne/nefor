-- Messages the frontend sends its own chat while a session opens. They never
-- go on the bus.
return {
  -- A saved session, read back (frontend/cold_open.lua).
  saved_in_order = "frontend.saved_in_order",
  saved_notice = "frontend.saved_notice",
  saved_runs = "frontend.saved_runs",
  -- A session that doesn't open (frontend/example_agent.lua): at startup,
  -- before leaving the session on screen, and after leaving it.
  session_rejected = "frontend.session_rejected",
  switch_refused = "frontend.switch_refused",
  replacement_failed = "frontend.replacement_failed",
}
