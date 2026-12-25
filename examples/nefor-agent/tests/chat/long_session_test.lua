-- The chat of a session with a thousand turns. An entry of the transcript is found and changed
-- without looking at the others, so the work for a turn doesn't grow with the session.
local T = dofile(_repo_root .. "/examples/nefor-agent/tests/chat/harness.lua")

-- What `work` costs: thousands of instructions of Lua, and the kilobytes that it writes. A copy
-- of a list is a single instruction, so only the second shows it.
local function cost(work)
  collectgarbage()
  collectgarbage("stop")
  local before = collectgarbage("count")
  local instructions = _instructions(work)
  local written = collectgarbage("count") - before
  collectgarbage("restart")
  return instructions, written
end

-- A person asks, the lead calls a tool and answers.
local function talk(lead, first, last)
  for number = first, last do
    local turn = "turn " .. number
    lead.add("turn_started", { turn_id = turn, run_id = "run" })
    lead.message(turn .. " prompt", "user", "question", { turn_id = turn })
    lead.add("message_started", { message_id = turn .. " calls", role = "assistant", turn_id = turn })
    lead.call(turn .. " calls", turn)
    lead.add("message_completed", { message_id = turn .. " calls" })
    lead.add("message_started", { message_id = turn .. " result", role = "tool", tool_call_id = turn })
    lead.add("tool_result_recorded", { exchange_id = "x:" .. turn, result = "found" })
    lead.add("message_completed", { message_id = turn .. " result" })
    lead.message(turn .. " answer", "assistant", "answer", { turn_id = turn })
    lead.add("turn_completed", { turn_id = turn, run_id = "run", detail = { model = "m", duration_ms = 1 } })
  end
end

local function most(what, now, before, factor)
  assert(now <= before * factor, ("%s: %.0f after %.0f"):format(what, now, before))
end

local chat = T.open()
local lead = chat.lead()
talk(lead, 1, 100)
local short_rows = { table.unpack(chat.rows) }

local function ten_turns(from) return function() talk(lead, from, from + 9) end end
local early_work, early_memory = cost(ten_turns(101))
talk(lead, 111, 1000)
local late_work, late_memory = cost(ten_turns(1001))
most("instructions for ten turns", late_work, early_work, 1.2)
most("memory for ten turns", late_memory, early_memory, 1.2)

-- A saved session is read as a whole, or row by row when a workflow has ended in it. A
-- thousand turns are ten times the work of a hundred.
local function reopening(rows) return cost(function() T.reopen(rows) end) end
local long_rows = { table.unpack(chat.rows) }
for _, way in ipairs { "as a whole", "row by row" } do
  local short_work, short_memory = reopening(short_rows)
  local long_work, long_memory = reopening(long_rows)
  most("instructions to open it " .. way, long_work, short_work, 12)
  most("memory to open it " .. way, long_memory, short_memory, 12)
  chat.rows = short_rows
  chat.workflow_ends("early")
  chat.rows = long_rows
  chat.workflow_ends("late")
end
