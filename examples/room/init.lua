-- A room where programs talk to each other. None of them is an AI.
-- Open it with `just run-example room`.

local json = nefor.json
local here = NEFOR_CONFIG_DIR
local diary = "/tmp/room-diary.jsonl"

-- Who is in the room. Each is an ordinary program: it reads lines and writes lines.
local programs = {
  door   = { "uv", "run", "--no-project", "python", here .. "/door.py" },  -- whoever connects can talk
  parrot = { "bun", here .. "/parrot.ts" },                                -- answers
  diary  = { "sh", "-c", "cat >> " .. diary },                             -- remembers
}

local function show(line, note)
  local message = json.decode(line)
  print(note .. message.from .. ": " .. message.text)
end

local function show_what_was_said_before()
  local file = io.open(diary)
  if not file then return end

  for line in file:lines() do
    show(line, "(before) ")
  end
  file:close()
end

-- Everyone in the room hears what is said, except the one who said it.
local function pass_on(line, room)
  local message = json.decode(line)
  for name, program in pairs(room) do
    if name ~= message.from then
      program:write(line)
    end
  end
end

-- What a program says goes on the bus.
local function say(name, line)
  local message = { from = name, text = line }
  nefor.engine.send(json.encode(message))
end

local function let_in(name, command, room)
  local function say_goodbye()
    room[name] = nil
    print(name .. " left the room")
  end

  room[name] = assert(nefor.spawn {
    command = command,
    on_stdout = function(line) say(name, line) end,
    on_stderr = function(line) print(name .. " complains: " .. line) end,
    on_exit = say_goodbye,
  })
end

local function open_room()
  local room = {} -- the programs that are in, by name

  -- What is on the bus goes to the screen and to the others.
  local function on_message(entry)
    show(entry.payload, "")
    pass_on(entry.payload, room)
  end

  nefor.bus.on_entry(on_message)
  for name, command in pairs(programs) do
    let_in(name, command, room)
  end
end

print [[
The room is open, and a parrot lives in it.
Come in from another terminal and say something:

  nc -U /tmp/room.sock

Everything said here is written down in /tmp/room-diary.jsonl.
Ctrl+C closes the room. Open it again, and it remembers.
]]
show_what_was_said_before()
open_room()
