local policy = require("nefor.compaction_policy")
local usual = { soft_percent = 60, step_percent = 10, hard_percent = 90 }
for _, valid in ipairs { usual, { kind = "Disabled" }, { soft_percent = 60.5, step_percent = 0.25, hard_percent = 90.5 } } do
  assert(policy.is_valid(valid))
end
assert(not policy.is_valid(nil))
for _, invalid in ipairs({false, {}, {60,10,90}, {kind="Disabled",extra=true},
  {soft_percent=0,step_percent=10,hard_percent=90},
  {soft_percent=90,step_percent=10,hard_percent=90}, {soft_percent=60,step_percent=0,hard_percent=90},
  {soft_percent=60,step_percent=10,hard_percent=101}, {soft_percent=0/0,step_percent=10,hard_percent=90},
  {soft_percent=60,step_percent=math.huge,hard_percent=90},
  {soft_percent=60,step_percent=10,hard_percent=90,extra=1}}) do
  assert(not policy.is_valid(invalid))
end
assert(policy.milestone(usual, 60) == 60 and policy.milestone(usual, 81) == 80 and policy.milestone(usual, 89.9) == 80)
assert(policy.milestone({ soft_percent = 60, step_percent = 1e-300, hard_percent = 90 }, 81) > 80)
