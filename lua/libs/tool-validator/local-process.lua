-- Adapt a local process to the approval task's cancellable await contract.
local M = {}
local outcomes = { [0] = "safe", [1] = "unsure", [2] = "denied" }

function M.submit(spawn, after, timeout_ms)
  return function(argv, stdin)
    return coroutine.yield(function(done)
      local active, stop_timer, stderr = true, nil, {}
      local child, err = spawn {
        command = argv,
        on_stderr = function(line) stderr[#stderr + 1] = line end,
        on_exit = function(code)
          if not active then return end
          active = false
          stop_timer()
          local outcome = outcomes[code]
          done(outcome, not outcome and ("classifier exited with status %s: %s")
            :format(tostring(code), table.concat(stderr, "\n")) or nil)
        end,
      }
      if not child then return done(nil, err) end
      -- The classifier reads a whole script, not just its first line.
      for line in (stdin .. "\n"):gmatch("([^\n]*)\n") do
        local ok, refused = child:write(line)
        if not ok then
          active = false
          child:kill()
          return done(nil, refused.message)
        end
      end
      child:close()
      stop_timer = after(timeout_ms, function()
        if not active then return end
        active = false
        child:kill()
        done(nil, "classifier timed out")
      end)
      return function()
        if not active then return end
        active = false
        stop_timer()
        child:kill()
      end
    end)
  end
end

return M
