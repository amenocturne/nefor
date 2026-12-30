-- What a provider counts of its accounts: a plan, and the cost of a session in two currencies.
local agent_side = require("runtime.provider_actor").agent_side

local sent = {}
local function record(payload)
  local message = nefor.json.decode(payload)
  sent[#sent + 1] = { from = message.from, kind = message.body.kind, body = message.body }
end
nefor.engine.send = record
-- What was published since the last call.
local function published()
  local new = sent
  sent = {}
  return new
end

local function options()
  return {
    usage = {
      exposures = {
        { usage_id = "meter/plan", initial = { kind = "unknown" } },
        { usage_id = "meter/a", initial = { kind = "unknown" } },
        { usage_id = "meter/b", initial = { kind = "unknown" } },
      },
      subscription = { usage_id = "meter/plan" },
      contributions = {
        { usage_id = "meter/a", price = function(usage) return usage.cost_a end, currency = "USD", event_kind = "meter.usage.a.recorded" },
        { usage_id = "meter/b", price = function(usage) return usage.cost_b end, currency = "EUR", event_kind = "meter.usage.b.recorded" },
      },
    },
  }
end

local limits_asked = {} -- the `reply` of each time
local function new(opts)
  local streams, cancelled = {}, {}
  local client = {
    limits = function(_, reply) table.insert(limits_asked, reply) end,
    stream = function(_, request, on_event)
      table.insert(streams, on_event)
      return { cancel = function() table.insert(cancelled, request) end }
    end,
  }
  local side = agent_side("meter", client, opts or options())
  side.read { origin = "step", payload = nefor.json.encode { type = "event", from = "mag-llm", body = {
    kind = "conversation.opened", conversation_id = "c", run_id = "lead", principal = "lead", system = "" } } }
  local meter = { side = side, cancelled = cancelled }
  function meter.ask(id)
    side.handle { kind = "conversation.provider.invoke", approval_policy = "Default", provider = "meter", model = "one",
      request_id = id, conversation_id = "c" }
    return streams[#streams]
  end
  function meter.charge(id, usage)
    local on_event = meter.ask(id)
    on_event { kind = "usage", usage = usage }
    on_event { kind = "completed" }
  end
  function meter.reading(account) return side.accounts.reading("meter/" .. account) end
  return meter
end

local meter = new()

meter.side.accounts.limits_changed { plan = "plus", windows = {} }
assert(meter.reading("plan").plan == "plus")
local change = published()
assert(#change == 1 and change[1].kind == "account_usage.values" and #change[1].body.values == 1)

-- === Prices ===

local on_event = meter.ask("r1")
on_event { kind = "usage", usage = { prompt_tokens = 11, completion_tokens = 7, cost_a = 0.5, cost_b = 2 } }
assert(meter.reading("a").amount == 0.5 and meter.reading("b").amount == 2)
local saw_a, saw_b = false, false
for _, event in ipairs(published()) do
  if event.kind == "meter.usage.a.recorded" then
    saw_a = event.body.amount == 0.5 and event.body.currency == "USD"
  elseif event.kind == "meter.usage.b.recorded" then
    saw_b = event.body.amount == 2 and event.body.currency == "EUR"
  elseif event.kind == "conversation.provider.event" then
    assert(event.body.latest_response_usage == nil, "the response is not known to have completed")
  end
end
assert(saw_a and saw_b)
on_event { kind = "completed", model = "one" }
local completed = published()
assert(#completed == 1 and completed[1].body.latest_response_usage.total_tokens == 18)
assert(completed[1].body.model == "one")

-- The tokens of a response that failed say nothing about the context window.
local plain = options()
plain.usage = nil
on_event = new(plain).ask("fails")
for _, event in ipairs {
  { kind = "usage", usage = { input_tokens = 900, output_tokens = 100 } },
  { kind = "failed", message = "failed response" },
} do
  on_event(event)
  for _, emitted in ipairs(published()) do assert(emitted.body.latest_response_usage == nil) end
end

-- A usage that is reported twice counts once, and what isn't known adds nothing.
on_event = meter.ask("r2")
on_event { kind = "usage", usage = { cost_a = 1 } }
on_event { kind = "usage", usage = { cost_a = 1 } }
on_event { kind = "completed" }
meter.charge("r3", {})
meter.ask("r4") { kind = "completed" }
meter.charge("r5", { cost_b = 3 })
assert(meter.reading("a").amount == 1.5 and meter.reading("b").amount == 5)

-- === Questions ===

-- A query is answered with what is known. The limits are asked for if they never came.
local function query(target, ...)
  published()
  limits_asked = {}
  target.side.handle { kind = "account_usage.query", usage_ids = { ... } }
  return published()
end
local answers = query(meter, "meter/plan", "meter/b")
assert(#limits_asked == 0 and #answers == 1 and #answers[1].body.values == 2)
assert(#query(meter, "other/total") == 0 and #limits_asked == 0)

local fresh = new()
answers = query(fresh, "meter/plan", "meter/b", "other/total")
assert(#limits_asked == 1 and #answers == 1)
assert(#answers[1].body.values == 1 and answers[1].body.values[1].usage_id == "meter/b")
limits_asked[1](nil, { code = "unauthorized", message = "not connected" })
assert(published()[1].body.values[1].usage.reason == "not connected")
query(fresh, "meter/plan")
limits_asked[1](nil, { code = "lost", message = "it exited with 9" })
assert(published()[1].body.values[1].usage.reason == "provider_transport_lost")
query(fresh, "meter/plan")
limits_asked[1] { plan = "pro" }
assert(published()[1].body.values[1].usage.plan == "pro")

-- === A resumed session ===

-- It counts its saved charges without publishing each one, and its next response adds to them.
local function saved(id, amount, sender)
  return { origin = "step", payload = nefor.json.encode { type = "event", from = sender or "meter",
    body = { kind = "meter.usage.a.recorded", usage_id = "meter/a", request_id = id, amount = amount, currency = "USD" } } }
end
local resumed = new()
local charges = { saved("one", 0.25), saved("two", 0.5), saved("one", 0.25), saved("elsewhere", 9, "other") }
resumed.side.read_old(charges, #charges)
assert(#published() == 0 and resumed.reading("a").amount == 0.75)
resumed.charge("three", { cost_a = 1, cost_b = 1 })
assert(resumed.reading("a").amount == 1.75)

-- One that arrives after a cancel counts too, and a session that is opened again has the
-- same sums.
local concurrent = new()
local a, b = concurrent.ask("A"), concurrent.ask("B")
published()
concurrent.side.handle { kind = "conversation.provider.cancel", request_id = "A" }
assert(#concurrent.cancelled == 1)
a { kind = "usage", usage = { cost_a = 0.25, cost_b = 1 } }
b { kind = "usage", usage = { cost_a = 0.5 } }
b { kind = "completed", model = "one" }
local written = {}
for i, row in ipairs(published()) do
  written[i] = { origin = "step", payload = nefor.json.encode { type = "event", from = row.from, body = row.body } }
end
local reopened = new()
reopened.side.read_old(written, #written)
for _, target in ipairs { concurrent, reopened } do
  assert(target.reading("a").amount == 0.75 and target.reading("b").amount == 1)
end

-- Thousands of small prices are right to a cent.
local long = new()
for i = 1, 20000 do long.charge("small-" .. i, { cost_a = 0.0123 }) end
assert(math.abs(long.reading("a").amount - 246) < 0.000001)

-- === Mistakes in the config ===

local invalid = options()
invalid.usage.contributions[1].event_kind = nil
assert(not pcall(new, invalid))
local twice = options()
twice.usage.contributions[2].usage_id = "meter/a"
assert(not pcall(new, twice))
