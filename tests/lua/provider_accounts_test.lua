-- What a provider counts of its accounts: a plan, and the cost of a session in two currencies.
local agent_side = require("libs.compositors.provider").agent_side

local sent = {}
nefor.engine.send = function(payload)
  local message = nefor.json.decode(payload)
  sent[#sent + 1] = { from = message.from, kind = message.body.kind, body = message.body }
end
-- What was published since the last call.
local function published()
  local new = sent
  sent = {}
  return new
end

local function options()
  return {
    conversations = { context = function() return { messages = {}, watermark = 0 } end },
    usage = {
      exposures = {
        { usage_id = "meter/plan", initial = { kind = "unknown" } },
        { usage_id = "meter/a", initial = { kind = "unknown" } },
        { usage_id = "meter/b", initial = { kind = "unknown" } },
      },
      subscription = { usage_id = "meter/plan" },
      contributions = {
        { usage_id = "meter/a", extension = "cost_a", currency = "USD", event_kind = "meter.usage.a.recorded" },
        { usage_id = "meter/b", extension = "cost_b", byok_extension = "byok_b", currency = "EUR",
          event_kind = "meter.usage.b.recorded" },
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
  local meter = { side = side, cancelled = cancelled }
  function meter.ask(id)
    side.handle { kind = "conversation.provider.invoke", approval_policy = "Default", provider = "meter", model = "one",
      request_id = id, conversation_id = "c" }
    return streams[#streams]
  end
  function meter.charge(id, completion_id, extensions)
    local on_event = meter.ask(id)
    on_event { kind = "usage", completion_id = completion_id, usage = { extensions = extensions } }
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
on_event { kind = "usage", completion_id = "same", usage = { prompt_tokens = 11, completion_tokens = 7,
  extensions = { cost_a = 1e-7, cost_b = 2e-7, byok_b = false } } }
assert(meter.reading("a").amount == "0.0000001" and meter.reading("b").amount == "0.0000002")
local saw_a, saw_b = false, false
for _, event in ipairs(published()) do
  if event.kind == "meter.usage.a.recorded" then
    saw_a = event.body.amount == "0.0000001" and event.body.currency == "USD"
  elseif event.kind == "meter.usage.b.recorded" then
    saw_b = event.body.amount == "0.0000002" and event.body.currency == "EUR"
  elseif event.kind == "conversation.provider.event.reported" then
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

-- A contradiction makes only its own total unknown, for the rest of the session.
meter.ask("r2") { kind = "usage", completion_id = "same",
  usage = { extensions = { cost_a = 0.5, cost_b = 2e-7, byok_b = false } } }
assert(meter.reading("a").reason == "completion_id_conflict")
meter.charge("r3", "later", { cost_a = 1, cost_b = 3e-7, byok_b = false })
assert(meter.reading("a").kind == "unknown" and meter.reading("b").amount == "0.0000005")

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
    body = { kind = "meter.usage.a.recorded", usage_id = "meter/a", contribution_id = id, amount = amount, currency = "USD" } } }
end
local resumed = new()
local charges = { saved("one", "0.1"), saved("two", "0.2"), saved("one", "0.1"), saved("elsewhere", "9", "other") }
resumed.side.read_old(charges, #charges)
assert(#published() == 0 and resumed.reading("a").amount == "0.3")
resumed.charge("more", "three", { cost_a = 99.7000001, cost_b = 1, byok_b = false })
assert(resumed.reading("a").amount == "100.0000001")

local damaged = new()
local rows = { saved("bad", "free"), saved("good", "0.5") }
damaged.side.read_old(rows, #rows)
assert(damaged.reading("a").reason == "malformed_contribution_record")

-- === A charge that is missing ===

-- One that arrives after a cancel still counts, but doesn't stand for the one of B.
local concurrent = new()
local a, b = concurrent.ask("A"), concurrent.ask("B")
published()
concurrent.side.handle { kind = "conversation.provider.cancel", request_id = "A" }
assert(#concurrent.cancelled == 1)
a { kind = "usage", completion_id = "charge-A", usage = { extensions = { cost_a = 0.25, cost_b = 1, byok_b = false } } }
assert(concurrent.reading("a").amount == "0.25")
b { kind = "completed", model = "one" }
assert(concurrent.reading("a").reason == "authoritative_usage_missing")

-- The session file says so too, so a reopened session doesn't show the 0.25.
concurrent.charge("later", "charge-later", { cost_a = 1, cost_b = 1, byok_b = false })
local lost, written = {}, {}
for i, row in ipairs(published()) do
  if row.body.unknown then lost[row.body.usage_id] = row.body.request_id end
  written[i] = { origin = "step", payload = nefor.json.encode { type = "event", from = row.from, body = row.body } }
end
local reopened = new()
reopened.side.read_old(written, #written)
for _, account in ipairs { "a", "b" } do
  assert(lost["meter/" .. account] == "B")
  local live, again = concurrent.reading(account), reopened.reading(account)
  assert(live.kind == again.kind and live.reason == again.reason and live.amount == again.amount, account)
end

-- === Mistakes in the config ===

local invalid = options()
invalid.usage.contributions[1].event_kind = nil
assert(not pcall(new, invalid))
local twice = options()
twice.usage.contributions[2].usage_id = "meter/a"
assert(not pcall(new, twice))
