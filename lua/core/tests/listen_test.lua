local listen = require("core.listen")
local bus = nefor.bus
local cut = 0
local deliver
local function on_entry(handler, start)
  local cursor = start and start - 1 or cut
  deliver = function(payload, position)
    if position > cursor then handler({ payload = payload }, position) end
  end
  return cut
end
nefor.bus = { on_entry = on_entry, on_event = error }

local calls = {}
local function old(rows)
  local content = {}
  for i, row in ipairs(rows) do content[i] = row.payload end
  calls[#calls + 1] = table.concat(content)
end
local function live(row)
  calls[#calls + 1] = row.payload
end
listen(live, old)
assert(#calls == 1 and calls[1] == "")
cut = 2
local saved = { { payload = "a" } }
listen(live, old, saved)
deliver("b", 1)
assert(#calls == 1)
deliver("c", 2)
deliver("d", 3)
assert(#calls == 3 and calls[2] == "abc" and calls[3] == "d")
assert(#saved == 1)
listen(live, nil, saved)
deliver("c", 2)
deliver("d", 3)
assert(#calls == 4 and calls[4] == "d")
nefor.bus = bus
