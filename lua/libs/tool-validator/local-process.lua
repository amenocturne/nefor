-- Adapt a local process to the approval task's cancellable await contract.
local M = {}
local outcomes = { [0] = "safe", [1] = "unsure", [2] = "denied" }

function M.submit(process, timeout_ms)
  return function(argv, stdin)
    return coroutine.yield(function(done)
      local active, stop_timer, stderr = true, nil, {}
      local ok, child = pcall(process.spawn, {
        cmd = argv[1], args = { table.unpack(argv, 2) }, stdin = stdin,
        on_stderr = function(line) stderr[#stderr + 1] = line end,
        on_exit = function(code)
          if not active then return end
          active = false
          stop_timer()
          local outcome = outcomes[code]
          done(outcome, not outcome and ("classifier exited with status %s: %s")
            :format(tostring(code), table.concat(stderr, "\n")) or nil)
        end,
      })
      if not ok then
        done(nil, tostring(child))
        return
      end
      stop_timer = process.after(timeout_ms, function()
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
