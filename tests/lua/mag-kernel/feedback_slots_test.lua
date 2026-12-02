local held = require("feedback-slots")
local eq = { __eq = function() return true end }
local a, b = setmetatable({}, eq), setmetatable({}, eq)
local writes, attempts, store = {}, {}, nil
local function snapshot(bytes) return { bytes = bytes, path = "/example" } end
store = held.new(4, 12, function(scope, ordinal, captured)
  writes[#writes + 1] = { scope, ordinal, captured.bytes, captured.path }
  attempts[ordinal] = (attempts[ordinal] or 0) + 1
  assert(not store.hold(scope, 99, snapshot("")), "same-scope hold during write")
  assert(store.drain(scope) == nil, "no reentrant drain")
  assert(not store.hold({}, 99, snapshot("1234567890")), "bytes charged during write")
  local path = captured.path
  captured.bytes, captured.path = "corrupt", "/corrupt"
  if ordinal == 1 and attempts[ordinal] == 1 then error("thrown writer failure") end
  if ordinal == 2 and attempts[ordinal] == 1 then return "retry", "retryable writer failure" end
  if ordinal == 3 then return "terminal", "collision" end
  return "written", path
end)
assert(a == b and not rawequal(a, b))
assert(not store.hold(a, 1, snapshot(string.rep("x", 13))))
local captured = snapshot("one")
local first = assert(store.hold(a, 1, captured))
captured.bytes, captured.path = "mutated", "/mutated"
assert(not store.hold(a, 1, snapshot("")), "duplicate ordinal")
assert(store.fallback(b, first) == "missing")
assert(not store.discard_accepted(b, first))
local later = assert(store.hold(a, 5, snapshot("five")))
local second = assert(store.hold(a, 2, snapshot("two")))
local foreign = assert(store.hold(b, 5, snapshot("ok")))
assert(not store.hold(a, 3, snapshot("")), "count cap")
assert(store.discard_accepted(b, foreign))
assert(not store.discard_accepted(b, foreign))
assert(not store.hold(a, 3, snapshot("xxx")), "byte cap")
local collision = assert(store.hold(a, 3, snapshot("xx")))
assert(#store.drain(b) == 0 and not store.hold(b, 7, snapshot("")))
local failed = assert(store.drain(a))
assert(#failed == 3 and failed[1].ordinal == 1 and failed[1].outcome == "retry")
assert(failed[2].ordinal == 2 and failed[2].outcome == "retry")
assert(failed[3].ordinal == 3 and failed[3].outcome == "terminal")
assert(#writes == 4 and writes[4][2] == 5)
assert(store.fallback(a, later) == "missing" and store.fallback(a, collision) == "missing")
assert(not store.discard_accepted(a, first) and not store.hold(a, 6, snapshot("")))
assert(#store.drain(a) == 0)
assert(#writes == 6 and writes[5][2] == 1 and writes[6][2] == 2)
for _, index in ipairs({1, 5}) do
  assert(rawequal(writes[index][1], a) and writes[index][3] == "one" and writes[index][4] == "/example")
end
assert(store.fallback(a, first) == "missing" and store.fallback(a, second) == "missing")
