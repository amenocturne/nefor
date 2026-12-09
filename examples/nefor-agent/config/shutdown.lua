-- Stop the graph host first so it can settle with its dependencies still live.
-- Process exit observations come after final output has been folded.
local M = {}

function M.new(options)
  local peers, code = {}, nil
  local closing
  local function finish()
    options.finish_journal(function(ok, err)
      if not ok then
        options.report(err)
        if code == 0 then code = 1 end
      end
      options.exit(code)
    end)
  end

  local function stop_dependencies()
    if not next(peers) then return finish() end
    for peer in pairs(peers) do options.close_input(peer) end
  end

  return {
    started = function(peer) peers[peer] = true end,
    exited = function(peer)
      if not peers[peer] then return end
      peers[peer] = nil
      if not closing then return end
      if peer == options.graph_host then stop_dependencies()
      elseif not next(peers) then finish() end
    end,
    stopping = function() return code ~= nil end,
    stop = function(status)
      if code ~= nil then return end
      code = status
      options.stop_actors(function()
        closing = true
        if peers[options.graph_host] then options.close_input(options.graph_host)
        else stop_dependencies() end
      end)
    end,
  }
end

return M
