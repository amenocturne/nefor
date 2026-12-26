-- Adapt a local process to the approval task's cancellable await contract.
local unanswered = require("nefor.unanswered")
local M = {}
local outcomes = { [0] = "safe", [1] = "unsure", [2] = "denied" }

function M.submit(spawn, after, timeout_ms)
  return function(argv, stdin)
    return coroutine.yield(function(done)
      local active, stop_timer, stderr = true, nil, {}
      local function finish(cleanup, outcome, problem)
        if not active then return end
        active = false
        do
          local _ <close> = unanswered.on_error(function(reason) done(nil, reason) end)
          cleanup()
        end
        done(outcome, problem)
      end

      local child, err = spawn {
        command = argv,
        on_stderr = function(line) stderr[#stderr + 1] = line end,
        on_exit = function(code)
          local outcome = outcomes[code]
          finish(stop_timer, outcome, not outcome and ("classifier exited with status %s: %s")
            :format(tostring(code), table.concat(stderr, "\n")) or nil)
        end,
      }
      if not child then return done(nil, err) end
      -- A classifier that has seen enough may stop reading. Its exit code decides.
      for line in (stdin .. "\n"):gmatch("([^\n]*)\n") do
        child:write(line)
      end
      child:close()
      stop_timer = after(timeout_ms, function()
        finish(function() child:kill() end, nil, "classifier timed out")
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
