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

  -- A peer that already exited refuses close_input; it is gone either way,
  -- and its exit observation, if one still comes, finds nothing to wait for.
  local function close(peer)
    if pcall(options.close_input, peer) then return true end
    peers[peer] = nil
    return false
  end

  local function stop_dependencies()
    local open = {}
    for peer in pairs(peers) do open[#open + 1] = peer end
    for _, peer in ipairs(open) do close(peer) end
    if not next(peers) then finish() end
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
        if not (peers[options.graph_host] and close(options.graph_host)) then
          stop_dependencies()
        end
      end)
    end,
  }
end

return M
