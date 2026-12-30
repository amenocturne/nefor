local sent = {}
local engine = {
  now = function() return 0 end,
  send = function(payload, target)
    sent[#sent + 1] = { payload = nefor.json.decode(payload), target = target }
  end,
}
nefor.engine = engine

local function noop() end
local report = dofile(assert(rawget(_G, "root")) .. "/examples/nefor-agent/runtime/process_loss.lua") {
  tools = { files = { name = "file-source", dependency_lost = noop }, gate = { name = "tool-gate" },
    actions = { process_lost = noop } },
}

local function popups()
  local rows = {}
  for _, row in ipairs(sent) do
    if row.payload.body.kind == "chat.popup" then rows[#rows + 1] = row.payload end
  end
  return rows
end

do
  report("basic-tools", "basic-tools stopped with exit code 3", false)
  local rows = popups()
  assert(#rows == 1, "an unexpected exit publishes one popup")
  assert(rows[1].from == "example-agent", "the frontend accepts popups from example-agent")
  assert(rows[1].body.level == "error" and rows[1].body.title == "plugin stopped")
  assert(rows[1].body.message == "basic-tools stopped with exit code 3", rows[1].body.message)
end

do
  sent = {}
  report("basic-tools", "basic-tools stopped with exit code 0", true)
  assert(#popups() == 0, "a plugin exiting during shutdown shows no popup")
end
