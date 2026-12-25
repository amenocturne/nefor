-- The entries of the transcript (entry.lua), in the order in which they are shown.
--
-- A session can have thousands of them, and most messages of the bus are about one: more text
-- of an answer, the result of a call. So the list knows each entry by names, and finds it
-- without looking at the others:
--
--   local place, answer = entries:find("answer", request_id)
--
-- An entry is never changed in place, but the list is. Copying it for every piece of an
-- answer would take longer the longer the session is.
local List = {}
List.__index = List

function List.new()
  return setmetatable({
    list = {},   -- the entries
    places = {}, -- the place of each entry
    named = {},  -- by name: the entries with it, in their order
  }, List)
end

-- === Names ===

local function key_of(name, id) return id == nil and name or name .. ":" .. id end

local function is_running(entry) return entry.kind == "tool_call" and entry.output == nil end

local function is_streaming(entry)
  return entry.role == "assistant" and (entry.streaming or entry.reasoning ~= nil and entry.reasoning.streaming)
end

--   answer, request id     is the answer to it
--   streaming              is an answer that isn't whole yet
--   prompt, place          is a prompt, by its place in the conversation
--   sent, queued           is a prompt that the lead hasn't read
--   tool call              with an id or without
--   running                is a tool call without a result
--   notice, id             shows this instruction file
--   compaction, request id
--   compacting             is a compaction that hasn't ended
local function names_of(entry)
  local names = {}
  local function is(name, id) names[key_of(name, id)] = true end
  if entry.role == "assistant" then is("answer", entry.request_id) end
  if is_streaming(entry) then is("streaming") end
  if entry.place then is("prompt", entry.place) end
  if entry.unread then is(entry.unread) end
  if entry.kind == "tool_call" then
    is("tool call")
    is("tool call", entry.id)
  end
  if is_running(entry) then is("running") end
  if entry.notice_id then is("notice", entry.notice_id) end
  if entry.kind == "compaction" then
    is("compaction", entry.request_id)
    if entry.status == "pending" then is("compacting") end
  end
  return names
end

-- Where in `same_name` the entry of this place is, or where it belongs. The list has the order
-- of the places, so half of it is left out at each step.
local function position(self, same_name, place)
  local first, after = 1, #same_name + 1
  while first < after do
    local middle = (first + after) // 2
    if self.places[same_name[middle]] < place then first = middle + 1 else after = middle end
  end
  return first
end

local function add_name(self, name, place, entry)
  local same_name = self.named[name] or {}
  self.named[name] = same_name
  table.insert(same_name, position(self, same_name, place), entry)
end

local function remove_name(self, name, place)
  local same_name = self.named[name]
  table.remove(same_name, position(self, same_name, place))
  if #same_name == 0 then self.named[name] = nil end
end

-- === Reading ===

function List:count() return #self.list end

-- For a loop over all entries: place, entry.
function List:each() return ipairs(self.list) end

-- The place of the last entry with this name, and the entry. Nothing when there is none.
function List:find(name, id)
  local same_name = self.named[key_of(name, id)]
  if not same_name then return nil end
  local entry = same_name[#same_name]
  return self.places[entry], entry
end

-- All entries with this name, in a list of their own.
function List:all(name) return { table.unpack(self.named[name] or {}) } end

function List:place_of(entry) return self.places[entry] end

-- === Changing ===

function List:push(entry)
  local place = #self.list + 1
  self.list[place], self.places[entry] = entry, place
  for name in pairs(names_of(entry)) do add_name(self, name, place, entry) end
end

function List:replace(place, entry)
  local old = self.list[place]
  local before, now = names_of(old), names_of(entry)
  self.list[place] = entry
  for name in pairs(before) do
    local same_name = self.named[name]
    if now[name] then same_name[position(self, same_name, place)] = entry
    else remove_name(self, name, place) end
  end
  for name in pairs(now) do
    if not before[name] then add_name(self, name, place, entry) end
  end
  self.places[old] = nil
  self.places[entry] = place
end

-- Those after it move up.
function List:remove(place)
  local entry = self.list[place]
  for name in pairs(names_of(entry)) do remove_name(self, name, place) end
  table.remove(self.list, place)
  self.places[entry] = nil
  for i = place, #self.list do self.places[self.list[i]] = i end
end

-- Forget the entry at this place and all after it.
function List:cut(place)
  for last = #self.list, place, -1 do self:remove(last) end
end

return List
