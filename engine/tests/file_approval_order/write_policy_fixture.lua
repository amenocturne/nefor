-- Substitute only the write policy selected by a test. Native preparation,
-- the gate decision and dispatch still run through the example's real actors.
-- The policy is the options the example passes to its basic-tools actor.
return function(case)
  return function(phase, value)
    if phase ~= "composition-start" then return value end
    local tools = require("libs.compositors.tools")
    local basic_actor_spec = tools.basic_actor_spec
    tools.basic_actor_spec = function(options)
      if case == "uncertain-marker" then
        local stock_decide = options.prepared_writes.decide
        options.prepared_writes.decide = function(resolved)
          if resolved:match('/uncertain%-marker%.txt$') then
            return 'unsure', 'fixture could not establish write safety'
          end
          return stock_decide(resolved)
        end
      elseif case == "review" then
        options.prepared_writes.decide = function() return 'unsure', 'fixture review' end
      elseif case == "ordinary-image" then
        options.prepared_writes = nil
        options.decide_write = { 'denied', 'read-only image fixture' }
      elseif case == "alias" then
        options.prepared_writes = require("runtime.write-folders").new(nefor.engine.cwd(), { '~/allowed-root-alias/..' })
      else
        error('unknown write policy fixture: ' .. tostring(case))
      end
      return basic_actor_spec(options)
    end
    return value
  end
end
