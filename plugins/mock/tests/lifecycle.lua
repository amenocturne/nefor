-- Step the timer queue by hand so the script can stay asleep while another call finishes.
local root = ... or "."
local queue = {}
local function later(_, callback) queue[#queue + 1] = callback end
local function step() assert(table.remove(queue, 1))() end
local env = setmetatable({ nefor = { process = { after = later } } }, { __index = _G })
local mock = assert(loadfile(root .. "/plugins/mock/lua/mock/init.lua", "t", env))()

local provider = mock.start {
  chunk_codepoints = 1,
  respond = function(request)
    local command = request.messages[1].content
    if command == "wait" then return mock.text("late", { delay_ms = 10 }) end
    if command == "read" then return mock.tool_call("read_file", { path = "README.md" }) end
    if command == "break" then error("script failed") end
    return mock.text(command)
  end,
}

local function send(text)
  local events = {}
  local call = provider:stream({ messages = { { role = "user", content = text } } },
    function(event) events[#events + 1] = event end)
  assert(#events == 0)
  return events, call
end

local waiting, call = send("wait")
local reply = send("a🐙")
step()
assert(#waiting == 0)
step()
assert(reply[1].text == "a" and reply[2].text == "🐙")
assert(reply[3].kind == "usage" and reply[4].kind == "completed" and reply[4].text == "a🐙")
call.cancel()
step()
assert(#waiting == 1 and waiting[1].kind == "cancelled")

local tools = send("read")
step()
assert(tools[2].kind == "tool_call" and tools[2].name == "read_file")
assert(tools[2].arguments.path == "README.md" and tools[3].finish_reason == "tool_calls")

local broken = send("break")
step()
assert(#broken == 1 and broken[1].kind == "failed" and broken[1].message:find("script failed"))
assert(#queue == 0)
