-- The approval policies in their order, and how decisions add up.
local approval = require("nefor.tool_approval")
local eq = dofile(_repo_root .. "/tests/lua/conversation-manager/harness.lua").eq

do -- Lua and MAG name the same policies, the narrower one first
  local file = assert(io.open(_repo_root .. "/mag/lib/nefor/contracts.mag"))
  local declared = {}
  for name in assert(file:read("a"):match("\ntype ToolApprovalPolicy = ([^\n]+)\n")):gmatch("[%w_]+") do declared[#declared + 1] = name end
  file:close()
  eq({ declared, approval.POLICIES }, { { "ReadOnly", "Default" }, { "ReadOnly", "Default" } })
end

eq({ approval.min("Default", "ReadOnly"), approval.min("ReadOnly", "Default") }, { "ReadOnly", "ReadOnly" })
eq({ approval.wider("Default", "ReadOnly"), approval.wider("ReadOnly", "Default"), approval.wider("ReadOnly", "ReadOnly") }, { true, false, false })
eq((approval.wider("Yolo", "Default")), true, "an unknown policy is never allowed")
eq({ approval.is_policy("ReadOnly"), approval.is_policy("Rules") }, { true, false })
eq({ approval.from_mag { constructor = "ReadOnly" } }, { "ReadOnly" })
eq(select(2, approval.from_mag { rules = {} }), "expected a ToolApprovalPolicy (ReadOnly | Default)")

for _, case in ipairs { { "safe", "safe", "safe" }, { "safe", "unsure", "unsure" }, { "unsure", "denied", "denied" }, { "safe", "maybe", "denied" } } do
  eq({ (approval.combine(case[1], case[2])), (approval.combine(case[2], case[1])) }, { case[3], case[3] })
end
