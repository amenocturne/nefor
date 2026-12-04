-- Substitute only the policy selected by a test. Native preparation, the
-- gate decision and dispatch still run through the example's real actors.
return function(case)
  return function(phase, value)
    if phase ~= "file-write-policy" then return value end
    if case == "uncertain-marker" then
      local stock_decide = value.prepared_writes.decide
      value.prepared_writes.decide = function(resolved)
        if resolved:match('/uncertain%-marker%.txt$') then
          return 'unsure', 'fixture could not establish write safety'
        end
        return stock_decide(resolved)
      end
    elseif case == "review" then
      value.prepared_writes.decide = function() return 'unsure', 'fixture review' end
    elseif case == "ordinary-image" then
      value.prepared_writes = nil
      value.decide_write = { 'denied', 'read-only image fixture' }
    elseif case == "alias" then
      value.prepared_writes = value.prepare({ '~/allowed-root-alias/..' })
    else
      error('unknown write policy fixture: ' .. tostring(case))
    end
    return value
  end
end
