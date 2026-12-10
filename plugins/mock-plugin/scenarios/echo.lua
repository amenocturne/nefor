-- echo.lua — echoes every event received back onto the bus.
--
-- Useful for testing round-trip delivery: send a peer plugin's event and
-- watch it come back stamped with `mock-plugin.echo` so you can tell the
-- original from the echo.

nefor.on_any(function(body, env)
  -- Do not echo a message that already bears this plugin’s sender identity.
  if body.kind == "mock-plugin.echo" then return end

  nefor.emit("echo", {
    echoed_kind = body.kind,
    echoed_from = env.from,
    echoed_ts = env.ts,
  })
end)

nefor.on_shutdown(function()
  nefor.log("mock-plugin(echo): shutting down")
end)
