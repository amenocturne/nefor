local argv = nefor.runtime.argv
local data = assert(os.getenv("NEFOR_DATA_DIR"))
local case = assert(os.getenv("FIXTURE_CASE"))
local request_id = os.getenv("NEFOR_PRIVATE_SESSION_REQUEST_ID")
assert(not os.getenv("NEFOR_PRIVATE_EXECUTOR_REPORT"))
assert(not os.getenv("NEFOR_PRIVATE_PLUGIN_EXIT_REPORT"))
assert(argv[1] == "--channel")
local resume = argv[3] == "--resume"
if resume then
  assert(#argv == 6 and argv[4] == "saved session" and argv[5] == "--mode" and argv[6] == "auto")
  assert(request_id == case .. "-request")
else
  assert(#argv == 6 and argv[3] == "--mode" and argv[4] == "ask" and argv[5] == "--" and argv[6] == "opaque arg")
  assert(not request_id)
end

local file = assert(io.open(data .. "/boots", "a"))
assert(file:write(argv[2], "\n"))
assert(file:close())
local handoff = not resume and case == "handoff"
local plugin_finished, reply_received = case ~= "plugin-exit", false
local function finish_if_ready()
  if plugin_finished and reply_received then
    nefor.engine.shutdown { code = 0, reason = "fixture finished", grace_ms = 1000 }
  end
end
if case == "plugin-exit" then
  nefor.plugins.spawn { name = "fixture-crash", command = { "/bin/sh", "-c", "exit 19" } }
end
local cursor = 0
function dispatch(log)
  for i = cursor + 1, #log do
    cursor = i
    if log[i].origin == "engine" then
      local body = nefor.json.decode(log[i].payload).body
      if body.kind == "engine.plugin_process_terminated" and body.plugin == "fixture-crash" then
        assert(body.outcome.kind == "exit_code" and body.outcome.code == 19)
        plugin_finished = true
        finish_if_ready()
      end
    end
  end
end
local line = handoff and {
  next_session = { resume = "saved session", permission_mode = "auto", request_id = "handoff-request" },
} or { boot = resume and "replacement" or "initial" }

local connector
connector = assert(nefor.process.spawn {
  cmd = assert(os.getenv("FIXTURE_CONNECTOR")),
  args = { argv[2] },
  stdin_piped = true,
  on_stdout = function(reply)
    local frame = nefor.json.decode(reply)
    if handoff then assert(frame.accepted == true) else assert(frame.fixture_received == true) end
    connector = nil -- release the stdin writer after receiving the reply
    collectgarbage()
    if case == "loss" and not resume then os.exit(29) end
    reply_received = true
    finish_if_ready()
  end,
})
assert(connector:write_stdin(nefor.json.encode(line) .. "\n"))
