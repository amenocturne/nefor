-- Called from the copy of the example agent that a flow runs (tests/fixtures/example-wrapper.lua). A flow
-- that needs more than this has a fixture.lua of its own.
return function(phase, value)
  if phase == "package-checkouts" then
    value.da = assert(os.getenv("NEFOR_FLOW_DA"))
  elseif phase == "actor-start" and os.getenv("NEFOR_FLOW_GATE_FIRST") == "1" then
    for i, actor in ipairs(value) do
      if actor.name == "tool-gate" then table.insert(value, 1, table.remove(value, i)) end
    end
  end
  local own = loadfile(os.getenv("NEFOR_FLOW_DIR") .. "/fixture.lua")
  if own then return own()(phase, value) end
  return value
end
