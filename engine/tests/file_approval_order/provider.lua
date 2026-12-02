local round = 0
nefor.on_ready_ok(function() nefor.emit_raw("gpt.hello", {}) end)
nefor.on("gpt.models.list_requested", function()
  nefor.emit_raw("gpt.models.listed", { models = { "gpt-test" }, context_windows = { ["gpt-test"] = 10000 } })
end)
nefor.on("gpt.completion.request", function(body)
  round = round + 1
  local f = assert(io.open(DIR .. "/model.jsonl", "a"))
  assert(f:write(nefor.json.encode(body), "\n"))
  assert(f:close())
  local result = { text = "done", finish_reason = "stop" }
  if round == 1 then
    result = { finish_reason = "tool_calls", tool_calls = { { id = "write-occurrence", name = "write_file",
      arguments = { path = DIR .. "/original.txt", new_string = "unapproved" } } } }
  end
  if round == 1 and CASE ~= 'mixed' and CASE ~= 'read-only' and CASE ~= 'alternate-owner' then
    result.tool_calls[1].arguments = { path = DIR .. '/edited.txt', old_string = 'seed', new_string = 'unapproved' }
  end
  if round == 1 and CASE == "mixed" then
    local first = result.tool_calls[1]
    if MODE ~= "safe" then first.arguments.new_string = 42 end
    result.tool_calls[2] = { id = "sibling-occurrence", name = "write_file",
      arguments = { path = DIR .. "/sibling.txt", new_string = "sibling content" } }
  end
  if round == 1 and CASE == "read-only" then
    result.tool_calls[2] = { id = "sibling-occurrence", name = "read_file",
      arguments = { path = DIR .. "/sibling.txt" } }
  end
  nefor.emit_raw("gpt.completion.event", { request_id = body.request_id, provider = "gpt", model = "gpt-test",
    event = "completed", result = result })
end)
