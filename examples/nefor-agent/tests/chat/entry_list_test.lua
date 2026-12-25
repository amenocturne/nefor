-- The entries of the transcript keep their places and names through every change. After each of
-- many changes, a plain search of all entries has to find the same.
local common = require("frontend.chat.common")
local Entry = require("frontend.chat.entry")
local entry_list = require("frontend.chat.entry_list")
local with, NONE = common.with, common.NONE

local function choose(list) return list[math.random(#list)] end
local function id() return choose { "a", "b", "c", "d" } end

-- Few ids, so that many entries share one.
local function some_entry()
  return choose {
    function() return with(Entry.answer(id()), { streaming = math.random(2) == 1 }) end,
    function() return with(Entry.user("text"), { place = math.random(4) }) end,
    function() return with(Entry.user("text"), { unread = choose { "sent", "queued" } }) end,
    function() return with(Entry.tool_call(id(), 1), { output = math.random(2) == 1 and "done" or nil }) end,
    function() return Entry.agents_md { path = "p", text = "t", notice_id = id() } end,
    function() return Entry.compaction(choose { "pending", "failed" }, { request_id = id() }) end,
    function() return Entry.system("line") end,
  }()
end

local function has(field) return function(entry, value) return entry[field] == value end end
local SEARCHES = {
  { "prompt", has("place"), 1, 2 },
  { "answer", function(entry, request) return entry.role == "assistant" and entry.request_id == request end, "a", "b" },
  { "tool call", function(entry, call) return entry.kind == "tool_call" and entry.id == call end, "a", "b" },
  { "notice", has("notice_id"), "a", "b" },
  { "streaming", function(entry) return entry.role == "assistant" and entry.streaming end },
  { "compaction", function(entry, request) return entry.kind == "compaction" and entry.request_id == request end, "a", "b" },
  { "compacting", function(entry) return entry.kind == "compaction" and entry.status == "pending" end },
  { "tool call", function(entry) return entry.kind == "tool_call" end },
  { "running", function(entry) return entry.kind == "tool_call" and entry.output == nil end },
  { "sent", function(entry) return entry.unread == "sent" end },
  { "queued", function(entry) return entry.unread == "queued" end },
}

local function check(entries, expected)
  assert(entries:count() == #expected)
  for place, entry in entries:each() do assert(entry == expected[place] and entries:place_of(entry) == place) end
  for _, search in ipairs(SEARCHES) do
    local name, is_it = search[1], search[2]
    for i = 3, math.max(3, #search) do
      local wanted, last, all = search[i], nil, {}
      for place, entry in ipairs(expected) do
        if is_it(entry, wanted) then last, all[#all + 1] = place, entry end
      end
      local place, entry = entries:find(name, wanted)
      assert(place == last and entry == expected[last], name)
      if wanted == nil then
        local found = entries:all(name)
        assert(#found == #all, name)
        for n, one in ipairs(all) do assert(found[n] == one, name) end
      end
    end
  end
end

math.randomseed(1)
local entries, expected = entry_list.new(), {}
for _ = 1, 3000 do
  local change, place = math.random(100), #expected > 0 and math.random(#expected)
  if not place or change <= 45 then
    local entry = some_entry()
    entries:push(entry)
    table.insert(expected, entry)
  elseif change <= 70 then
    -- The same entry with something new, or another one.
    local entry = change <= 55 and some_entry()
      or with(expected[place], choose { { streaming = NONE }, { output = "done" }, { place = math.random(4) } })
    entries:replace(place, entry)
    expected[place] = entry
  elseif change <= 99 then
    entries:remove(place)
    table.remove(expected, place)
  else
    entries:cut(place)
    for last = #expected, place, -1 do table.remove(expected, last) end
  end
  check(entries, expected)
end
