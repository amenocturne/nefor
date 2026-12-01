nefor.on_ready_ok(function()
  nefor.emit("hello", { model = "mock-model" })
  nefor.emit("auth.status", { state = "connected" })
end)

nefor.on(nefor.name .. ".completion.request", function(body)
  -- Leave the request open: only loss of MAG can settle the turn.
  nefor.emit("completion.event", {
    request_id = body.request_id, event = "text_delta", text = "Mock turn is in flight",
  })
end)
