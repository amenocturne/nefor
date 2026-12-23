-- A room where programs talk to each other. None of them is an AI.
-- Open it with `just run-example room`.

local json, here = nefor.json, NEFOR_CONFIG_DIR
local diary = "/tmp/room-diary.jsonl"

-- Who is in the room. Each is an ordinary program: it reads lines and writes lines.
local programs = {
  door   = { "uv", "run", "--no-project", "python", here .. "/door.py" },  -- whoever connects can talk
  parrot = { "bun", here .. "/parrot.ts" },                                -- answers
  diary  = { "sh", "-c", "cat >> " .. diary },                             -- remembers
}

-- What is already in the diary happened: put it back on the bus, but don't act on it again.
local past = {}
local file = io.open(diary)
if file then
  for line in file:lines() do past[#past + 1] = { ts = nefor.engine.now(), origin = "diary", payload = line } end
  file:close()
end
nefor.bus.set_resumed_predicate(function(position) return position <= #past end)

-- What is on the bus goes to everyone but the one who said it, and to the screen.
nefor.bus.on_fold(function(entry, _, index)
  local message = json.decode(entry.payload)
  print((index <= #past and "(before) " or "") .. message.from .. ": " .. message.text)
end, true)
nefor.bus.on_entry(function(entry)
  local message = json.decode(entry.payload)
  for name in pairs(programs) do
    if name ~= message.from then nefor.engine.deliver(name, entry.payload) end
  end
end)

-- What a program says goes on the bus.
function invoke_from_plugin_batch(name, lines)
  for _, line in ipairs(lines) do nefor.engine.send(json.encode { from = name, text = line }) end
end

if #past > 0 then nefor.engine.publish(past) end
for name, command in pairs(programs) do nefor.plugins.spawn { name = name, command = command } end

print [[
The room is open, and a parrot lives in it.
Come in from another terminal and say something:

  nc -U /tmp/room.sock

Everything said here is written down in /tmp/room-diary.jsonl.
Ctrl+C closes the room. Open it again, and it remembers.
]]
