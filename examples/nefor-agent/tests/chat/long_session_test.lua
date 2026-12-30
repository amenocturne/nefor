-- The chat of a session with a thousand turns. An entry of the transcript is found and changed
-- without looking at the others, so the work for a turn doesn't grow with the session.
local T = dofile(_repo_root .. "/examples/nefor-agent/tests/chat/harness.lua")
local count_instructions = assert(rawget(_G, "_instructions"))

-- What `work` costs: thousands of instructions of Lua, and the kilobytes that it writes. A copy
-- of a list is a single instruction, so only the second shows it.
local function cost(work)
  collectgarbage()
  collectgarbage("stop")
  local before = collectgarbage("count")
  local instructions = count_instructions(work)
  local written = collectgarbage("count") - before
  collectgarbage("restart")
  return instructions, written
end

-- A person asks, the lead calls a tool and answers.
local function talk(lead, first, last)
  for number = first, last do
    local call = "call " .. number
    lead.starts()
    lead.hears("question")
    lead.answers("", { { call } })
    lead.asks { role = "tool", tool_call_id = call, tool_name = "read", content = "found" }
    lead.answers("answer")
    lead.ends()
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

-- A thousand turns are ten times the work of a hundred.
local function reopening(rows) return cost(function() T.reopen(rows) end) end
local short_work, short_memory = reopening(short_rows)
local long_work, long_memory = reopening(chat.rows)
most("instructions to open it", long_work, short_work, 12)
most("memory to open it", long_memory, short_memory, 12)
