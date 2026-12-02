local new = dofile(assert(arg[1], "pass exact cohort module source"))
for _, writer_first in ipairs({false,true}) do
  local count = 0
  local c = new("A",{"result","completion"},function() count=count+1 end)
  c.written("result",10,"B"); c.written("completion",11,"B")
  if writer_first then c.written("result",10,"A"); c.written("completion",11,"A") end
  c.canonical("result",10); c.canonical("completion",11); assert(count==0)
  c.exact_acceptance(); assert(count==(writer_first and 1 or 0))
  c.written("result",10,"A"); assert(count==(writer_first and 1 or 0))
  c.written("completion",11,"A"); c.exact_acceptance(); assert(count==1)
end
for _, bad in ipairs({"missing","wrong-opening","wrong-sequence","revoked","not-accepted"}) do
  local count=0
  local c=new("A",{"result","completion"},function() count=count+1 end)
  c.canonical("result",1); c.canonical("completion",2); c.written("result",1,"A")
  if bad=="revoked" then c.terminal() end
  if bad~="not-accepted" then c.exact_acceptance() end
  if bad~="missing" then c.written("completion",bad=="wrong-sequence" and 3 or 2,bad=="wrong-opening" and "B" or "A") end
  assert(count==0,bad)
end
print("join contract: both valid arrival orders, exactly one discard, five negative cases")

for _, ids in ipairs({{}, {"a", "a"}, {[1]="a", [3]="b"}, {"a", surprise="b"}}) do
  assert(not pcall(new,"A",ids,function() end))
end
local duplicate = 0
local d = new("A",{"event"},function() duplicate = duplicate + 1 end)
d.canonical("event", 5); d.written("event", 5, "A"); d.written("event", 6, "A")
d.exact_acceptance(); d.written("event", 5, "A"); assert(duplicate == 0)
print("malformed cohorts and conflicting duplicate receipts fail closed")
