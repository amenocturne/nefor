local policy = require("nefor.compaction_policy")
local snapshot = require("nefor.model_snapshot")
local raw = {soft_percent=60,step_percent=10,hard_percent=90}
local p = assert(policy.validate(raw))
assert(policy.validate(nil) == nil)
local disabled = {kind="Disabled"}
assert(policy.validate(disabled).kind == "Disabled")
assert(policy.raw(policy.validate(disabled)).kind == "Disabled")
assert(policy.validate(nefor.json.decode("null")) == nil)
assert(policy.validate({kind="Disabled",extra=true}) == nil)
assert(policy.validate({soft_percent=60.5,step_percent=0.25,hard_percent=90.5}))
for _, invalid in ipairs({false, {}, {60,10,90}, {soft_percent=0,step_percent=10,hard_percent=90},
  {soft_percent=90,step_percent=10,hard_percent=90}, {soft_percent=60,step_percent=0,hard_percent=90},
  {soft_percent=60,step_percent=10,hard_percent=101}, {soft_percent=0/0,step_percent=10,hard_percent=90},
  {soft_percent=60,step_percent=math.huge,hard_percent=90},
  {soft_percent=60,step_percent=10,hard_percent=90,extra=1}}) do
  assert(policy.validate(invalid) == nil)
end
assert(policy.milestone(p, 60) == 60 and policy.milestone(p, 81) == 80 and policy.milestone(p, 89.9) == 80)
local tiny = assert(policy.validate({soft_percent=60,step_percent=1e-300,hard_percent=90}))
assert(policy.milestone(tiny, 81) > 80)
local copied=assert(snapshot.copy({provider="p",model="m",compaction_policy=raw,
  profiles={current={provider="p",model="m",compaction_policy=raw}}}))
raw.soft_percent=61
assert(copied.compaction_policy.soft_percent == 60 and copied.profiles.current.compaction_policy.soft_percent == 60)
assert(snapshot.copy({provider="p",model="m",compaction_policy={}}) == nil)
assert(snapshot.copy({provider="p",model="m",profiles={current={provider="p",model="m",compaction_policy={}}}}) == nil)
assert(snapshot.copy({provider="p",model="m",compaction_policy=nefor.json.decode("null")}) == nil)
assert(snapshot.copy({provider="p",model="m"}) == nil)
assert(snapshot.copy({provider="p",model="m",compaction_policy=disabled,profiles={worker={provider="p",model="m"}}}) == nil)
assert(snapshot.copy({provider="p",model="m",compaction_policy=disabled,profiles={worker={provider="p",model="m",compaction_policy=nefor.json.decode("null")}}}) == nil)
print("compaction pure policy assertions passed")

local options = {nested={value="preserved"}}
local source = {provider="p",model="m",compaction_policy=disabled,provider_options=options,profiles={worker={provider="p",model="m",provider_options=options,compaction_policy={soft_percent=60,step_percent=10,hard_percent=90}}}}
local copy = assert(snapshot.copy(source))
assert(copy.compaction_policy.kind == "Disabled")
options.nested.value = "changed"
source.profiles.worker.compaction_policy.soft_percent = 61
assert(copy.provider_options.nested.value == "preserved")
assert(copy.profiles.worker.provider_options.nested.value == "preserved")
assert(copy.profiles.worker.compaction_policy.soft_percent == 60)
assert(snapshot.copy({provider="p",model="m",profiles={worker={provider="p",model="m",compaction_policy=nefor.json.decode("[]")}}}) == nil)
