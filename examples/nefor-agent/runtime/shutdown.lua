-- How the engine ends, once somebody has called `stop`:
--
--   1. the lead and the workflows are told to stop (`stop_agents`)
--   2. the mag process gets no more input. It ends the graphs, and the programs their
--      nodes work with are still there for that
--   3. every other program gets no more input
--   4. when all of them are gone, the session is written to its end, and the engine exits
--
-- A program that has gone says so in an exit observation (process_loss.lua), after the
-- last thing it wrote.
local M = {}

-- `graphs` is the name of the mag process, and `finish_session(done)` writes the rest of
-- the session.
function M.new(graphs, stop_agents, finish_session)
  local running = {} -- the programs, by name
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
    if nefor.engine.close_input(name) then
      running[name] = "closing"
      return true
    end
    running[name] = nil
  end

  local function close_the_others()
    local names = {}
    for name in pairs(running) do names[#names + 1] = name end
    for _, name in ipairs(names) do close(name) end
    if not next(running) then finish() end
  end

  -- The frontend can interrupt before it waits for the session to flush.
  local interrupted = false
  local function interrupt(sender)
    if interrupted then return end
    interrupted = true
    stop_agents(sender)
  end

  return {
    interrupt = interrupt,
    started = function(name) running[name] = "open" end,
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
      interrupt("example-agent")
      -- What the agents have just said is on the bus. It has to reach the programs first.
      nefor.engine.defer(function()
        closing = true
        if not (running[graphs] and close(graphs)) then close_the_others() end
      end)
    end,
  }
end

return M
