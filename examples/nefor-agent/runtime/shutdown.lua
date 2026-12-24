-- How the engine ends, once somebody has called `stop`:
--
--   1. the lead and the workflows are told to stop (`stop_agents`)
--   2. the mag process gets no more input. It ends the graphs, and the programs their
--      nodes work with are still there for that
--   3. every other program gets no more input
--   4. when all of them are gone, the session is written to its end, and the engine exits
--
-- A program that has gone says so in its exit callback, after the
-- last thing it wrote. One that hasn't started yet has nothing to end, and may not read
-- for a while, so it is killed instead.
local M = {}

-- `graphs` is the name of the mag process, and `finish_session(done)` writes the rest of
-- the session.
function M.new(graphs, stop_agents, finish_session)
  local running = {} -- the programs, by name
  local ready = {}   -- those that have said that they are there
  local code         -- the exit code, from `stop` on
  local closing      -- step 2 or later

  local function finish()
    finish_session(function(ok, err)
      if not ok then
        io.stderr:write("nefor: session finalization failed: " .. tostring(err) .. "\n")
        io.stderr:flush()
        if code == 0 then code = 1 end
      end
      nefor.engine.exit(code)
    end)
  end

  -- A program that has just gone can't be closed. It is not waited for either.
  local function close(name)
    local program = running[name]
    local ended
    if ready[name] then ended = program:close() else ended = program:kill() end
    if ended then
      running[name] = "closing"
      return true
    end
    running[name] = nil
  end

  local function close_the_others()
    for name in pairs(running) do close(name) end
    if not next(running) then finish() end
  end

  return {
    started = function(name, child)
      running[name] = child
      nefor.bus.on_event(name .. ".hello", function() ready[name] = true end)
    end,
    -- True once it was closed here, so that its end is no loss.
    input_closed = function(name) return running[name] == "closing" end,
    exited = function(name)
      if not running[name] then return end
      running[name] = nil
      if not closing then return end
      if name == graphs then close_the_others()
      elseif not next(running) then finish() end
    end,
    stopping = function() return code ~= nil end,
    stop = function(status)
      if code then return end
      code = status
      stop_agents()
      -- What the agents have just said is on the bus. It has to reach the programs first.
      nefor.engine.defer(function()
        closing = true
        if not (running[graphs] and close(graphs)) then close_the_others() end
      end)
    end,
  }
end

return M
