local manager = require("libs.conversation-manager")
local domain = manager.domain
local function eq(a, b) assert(domain.equal(a, b), "values differ: " .. tostring(a) .. " / " .. tostring(b)) end

-- What a provider is asked to compact: the conversation as it was when it accepted the
-- compaction, whatever has happened to it since.
local json = nefor.json
local parity = dofile(_repo_root .. "/tests/lua/conversation-manager/compaction_parity_fixture.lua")
local provider = parity.provider
local published = {}
local old_engine = nefor.engine
nefor.engine = {
  now = function() return "t" end,
  send = function(payload) published[#published + 1] = json.decode(payload).body end,
}

for _, compatible in ipairs({ true, false }) do
  local case = parity.new(compatible, json.decode('{"service_tier":"fast","opaque":{"empty":[]}}'))
  local id, event, delta = case.id, case.event, case.delta
  local expected = parity.request(case.baseline)
  eq(expected.options, json.decode('{"service_tier":"fast","opaque":{"empty":[]}}'))

  local function new_actor()
    local asked = {}
    local spec = require("libs.compositors.provider").new(provider, function()
      return { compact = function(_, question, on_event)
        question.input = nil
        asked[#asked + 1] = { request = question, on_event = on_event }
        return { cancel = function() end }
      end }
    end, { conversations = case.reader })
    return spec, asked
  end
  local function notify(spec, notification, sequence)
    local wire = domain.copy(notification); wire.sequence = sequence
    spec.receive_msg { origin = "step",
      payload = json.encode { type = "event", from = "conversation-manager", body = wire } }
  end
  local function assert_parity(stage)
    local accepted = assert(case.reader:accepted_compaction(id, event.request_id, event.sequence))
    assert(domain.equal(accepted, case.baseline), id .. ": accepted input changed after " .. stage)
    local spec, asked = new_actor()
    notify(spec, delta, event.sequence)
    assert(#asked == 1 and domain.equal(asked[1].request, expected), id .. ": request after " .. stage)
  end

  assert_parity("acceptance")
  case.add_late_facts()
  assert(not domain.equal(parity.request(case.live_input()), expected),
    "the late completion must change the live provider input")
  assert_parity("late close and tail growth")

  local spec, asked = new_actor()
  published = {}
  notify(spec, delta, event.sequence)
  eq(#asked, 1)
  local checkpoint = { provider = provider, model = parity.model, format = parity.format,
    artifact = { items = { { type = "compaction", encrypted_content = "advanced artifact" } } } }
  asked[1].on_event { kind = "completed", checkpoint = checkpoint }
  eq(#published, 1)
  eq(published[1].kind, "conversation.context.compact.complete")
  eq(published[1].request_id, event.request_id)
  case.fact("context_compaction_completed", published[1])
  eq(case.live().pending_compaction, nil)
  eq(case.live().compaction.request_id, event.request_id)
  assert_parity("checkpoint advance")
  case.replace_branch()
  eq(case.live().compaction.request_id, "seed")
  assert_parity("rewind and branch replacement")

  local unreadable = case.pending_delta(case.admit("unreadable", case.live().history_length))
  local prefix_msg = case.prefix_message()
  local completed_sequence = prefix_msg.completed_sequence
  -- Simulate a missing historical closure after a valid acceptance.
  prefix_msg.completed_sequence = nil
  published = {}
  notify(spec, unreadable, unreadable.sequence)
  prefix_msg.completed_sequence = completed_sequence
  eq(#asked, 1)
  eq(#published, 1)
  eq(published[1].kind, "conversation.context.compact.failed")
  eq(published[1].request_id, "unreadable")
  eq(published[1].error.code, "compaction_prefix_incomplete")
  case.fact("context_compaction_failed", published[1])
  eq(case.live().pending_compaction, nil)
end
nefor.engine = old_engine
