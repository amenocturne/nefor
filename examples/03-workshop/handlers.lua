-- Two jobs for Lua. Agents propose and review a rule. Bash tries it.
-- Neither handler knows which step comes next.
local function describe(rule)
  return (rule.whole_word and "whole word" or "substring") .. ", "
    .. (rule.ignore_case and "ignore case" or "match case")
end

local function review(rule, answer)
  -- A plausible mistake. This reviewer checks that capitals work but
  -- forgets about longer words containing the password.
  if rule.ignore_case then answer("yes") else answer("SWORDFISH should work too.") end
end

local function check(here, firing, done)
  local rule = firing.input.value -- Approved carries the rule the reviewer saw.
  local result
  -- A proposal supplies two switches. It never supplies shell code or
  -- chooses which program to run.
  local child, err = nefor.spawn {
    command = { "bash", here .. "/visitors.sh", rule.whole_word and "word" or "anywhere",
      rule.ignore_case and "fold" or "match" },
    on_stdout = function(line) result = line end,
    on_exit = function(code)
      if not result then return done(nil, "Visitor check stopped with code " .. code) end
      print("Visitors (exit " .. code .. "): " .. result)
      if code == 0 then
        done { constructor = "Passed", value = { ok = true, message = describe(rule) } }
      else
        done { constructor = "Failed", value = { reason = result } }
      end
    end,
  }
  if not child then done(nil, err) end
end

return function(options)
  local function ask_you(_, answer)
    print("Reviewer: type yes to approve, or explain what should change.")
    local ask = dofile(options.root .. "/ask.lua")
    ask(answer)
  end

  local reviewer = options.reviewer == "you" and ask_you or review
  -- Each call to this function gives a workshop its own implementer.
  -- Both kinds of feedback revisit that same implementer and spend one retry.
  local attempts, retries = 0, options.retries or 2
  local function implement(work, done)
    print("Implementer hears: " .. work.reason)
    if attempts > retries then
      return done { constructor = "Stuck", value = { ok = false, message = work.reason } }
    end
    attempts = attempts + 1
    -- Scripted for the demo. Try swapping this for another reasoner,
    -- like the doorman. The graph and the visitor test stay the same.
    local rule = { ignore_case = attempts >= 2, whole_word = attempts >= 3 }
    print("Proposal " .. attempts .. ": " .. describe(rule))
    done { constructor = "Proposed", value = rule }
  end

  local function agent(firing, done)
    if firing.params.role == "implementer" then return implement(firing.input, done) end
    if firing.params.role ~= "reviewer" then return done(nil, "Unknown agent: " .. firing.params.role) end
    reviewer(firing.input, function(words, err)
      if not words then return done(nil, err) end
      if words:lower() == "yes" then
        print("Reviewer: approved.")
        done { constructor = "Approved", value = firing.input }
      else
        print("Reviewer: changes requested.")
        done { constructor = "Changes", value = { reason = words } }
      end
    end)
  end

  return {
    ["workshop.agent"] = agent,
    ["workshop.check"] = function(firing, done) check(options.root, firing, done) end,
  }
end
