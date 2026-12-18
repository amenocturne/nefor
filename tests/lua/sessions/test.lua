-- tests/lua/sessions/test.lua — test escape hatches for the sessions actor.
--
-- Loaded only by the session test harness via the explicit test-only module
-- `require("sessions.test")`. Production
-- code requires `require("libs.sessions")` and never reaches this surface.

return function(sessions)
  local i = sessions._internals

  return {
    -- Reset this actor instance. Used between test cases.
    _reset = i.reset_state,

    -- Drive the persistence path directly without pumping the bus.
    _persist_envelope = i.persist_envelope,

    _on_engine_shutdown = function(_payload) i.do_shutdown() end,
  }
end
