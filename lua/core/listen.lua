-- A reader learns the past in one call, then acts on one new message at a time.
-- The append position includes messages still on their way to Lua.
return function(receive, read_old, saved)
  if not read_old then
    nefor.bus.on_entry(function(entry) receive(entry) end)
    return
  end

  local rows = {}
  for i, entry in ipairs(saved or {}) do
    rows[i] = { origin = entry.origin, target = entry.target, ts = entry.ts, payload = entry.payload }
  end
  local through
  local function finish()
    read_old(rows, saved and #saved or 0)
    rows = nil
  end
  local function next_row(entry, position)
    if position > through then
      receive(entry)
      return
    end
    rows[#rows + 1] = entry
    if position == through then finish() end
  end
  through = nefor.bus.on_entry(next_row, 1)
  if through == 0 then finish() end
end
