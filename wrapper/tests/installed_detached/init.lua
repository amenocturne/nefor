local argv = nefor.runtime.argv
local data = assert(os.getenv("NEFOR_DATA_DIR"))
local case = assert(os.getenv("FIXTURE_CASE"))
local request_id = os.getenv("NEFOR_PRIVATE_SESSION_REQUEST_ID")
assert(not os.getenv("NEFOR_PRIVATE_EXECUTOR_REPORT"))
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
function dispatch() end
local handoff = not resume and case == "handoff"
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
    nefor.engine.shutdown { code = 0, reason = "fixture finished", grace_ms = 1000 }
  end,
})
assert(connector:write_stdin(nefor.json.encode(line) .. "\n"))
