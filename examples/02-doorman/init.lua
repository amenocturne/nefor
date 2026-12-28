-- The Last Laugh needs a doorman. Keep the door and change who answers.
-- With the password doorman, try saying "swordfishing". The workshop
-- down the hall will have something to say about that.
--
--   just run-example 02-doorman password    knows one word
--   just run-example 02-doorman you         asks you
--   just run-example 02-doorman model       asks gemma3
--   just run-example 02-doorman model lfm3  asks lfm3 instead
--
-- They are in doormen/. Nothing in this file knows the difference.

local json = nefor.json

local who = nefor.runtime.argv[1] or "password"
print("The door is closed. The doorman today: " .. who .. ".")
print [[
Knock from another terminal, and say something:

  nc -U /tmp/door.sock

Ctrl+C sends everybody home.
]]

local doorman = require("doormen." .. who)

local function say(from, text)
  local message = { from = from, text = text }
  nefor.engine.send(json.encode(message))
end

-- The doorman hears what was said and answers when ready: at once, or in a minute.
local function ask_the_doorman(said)
  local function decide(let_in, words)
    say("doorman", words)
    say("door", let_in and "opens" or "stays closed")
  end
  doorman(said, decide)
end

local door = assert(nefor.spawn {
  command = { "bun", NEFOR_CONFIG_DIR .. "/door.ts", "/tmp/door.sock" },
  on_stdout = function(line) say("visitor", line) end,
  on_stderr = function(line) print("the door complains: " .. line) end,
})

local function on_message(entry)
  local message = json.decode(entry.payload)
  local line = message.from .. ": " .. message.text
  print(line)

  if message.from == "visitor" then
    ask_the_doorman(message.text)
  else
    door:write(line)
  end
end

nefor.bus.on_entry(on_message)
