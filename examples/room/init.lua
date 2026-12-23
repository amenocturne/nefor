-- A room where programs talk to each other. None of them is an AI.
-- Open it with `just run-example room`.

local json = nefor.json
local here = NEFOR_CONFIG_DIR
local diary = "/tmp/room-diary.jsonl"

-- Each program speaks in lines. Put what it says on the bus.
local function join(name, command)
  return assert(nefor.spawn {
    command = command,
    on_stdout = function(line)
      nefor.engine.send(json.encode { from = name, text = line })
    end,
  })
end

local door = join("door", { "uv", "run", "--no-project", "python", here .. "/door.py" })
local parrot = join("parrot", { "bun", here .. "/parrot.ts" })
local notebook = join("diary", { "sh", "-c", "cat >> " .. diary })

local function show(message, note)
  print(note .. message.from .. ": " .. message.text)
end

local function show_what_was_said_before()
  local file = io.open(diary)
  if not file then return end

  for line in file:lines() do
    show(json.decode(line), "(before) ")
  end
  file:close()
end

-- The door and the parrot hear each other. The diary hears both.
local function on_message(entry)
  local line = entry.payload
  local message = json.decode(line)
  show(message, "")
  if message.from == "door" then
    parrot:write(line)
  else
    door:write(line)
  end
  notebook:write(line)
end

print [[
The room is open, and a parrot lives in it.
Come in from another terminal and say something:

  nc -U /tmp/room.sock

Everything said here is written down in /tmp/room-diary.jsonl.
Ctrl+C closes the room. Open it again, and it remembers.
]]
show_what_was_said_before()

nefor.bus.on_entry(on_message)
