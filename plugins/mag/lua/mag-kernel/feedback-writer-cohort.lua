-- One bounded, private writer-evidence cohort. Callers must authenticate origin;
-- do not call this from an arbitrary bus envelope. This checkpoint is not wired.
-- The manager verifier delivers an independent exact-acceptance bit. Individual
-- sequences arrive only from its matched canonical event receipts.
return function(opening, event_ids, discard)
  assert(type(opening) == "string" and #opening > 0)
  assert(type(event_ids) == "table" and #event_ids > 0 and #event_ids <= 64)
  assert(type(discard) == "function")
  local count = 0
  for index in pairs(event_ids) do
    assert(math.type(index) == "integer" and index >= 1 and index <= #event_ids)
    count = count + 1
  end
  assert(count == #event_ids, "writer cohort must name a dense exact set")
  local slots, manager_ok, closed = {}, false, false
  for _, id in ipairs(event_ids) do
    assert(type(id) == "string" and #id > 0 and not slots[id]); slots[id] = {}
  end
  local function finish()
    if closed or not manager_ok then return false end
    for _, slot in pairs(slots) do
      if not slot.accepted or slot.accepted ~= slot.written then return false end
    end
    closed, slots = true, {}
    discard()
    return true
  end
  local function remember(id, seq, key)
    if closed or math.type(seq) ~= "integer" or seq < 1 then return false end
    local slot = slots[id]; if not slot then return false end
    if slot[key] and slot[key] ~= seq then closed, slots = true, {}; return false end
    slot[key] = seq
    return finish()
  end
  return {
    canonical = function(id, seq) return remember(id, seq, "accepted") end,
    written = function(id, seq, writer_opening)
      if writer_opening ~= opening then return false end
      return remember(id, seq, "written")
    end,
    exact_acceptance = function() manager_ok = true; return finish() end,
    terminal = function() closed, slots = true, {} end,
  }
end
