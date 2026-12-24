package.path = _repo_root .. "/plugins/chatgpt-provider/lua/?/init.lua;" .. _repo_root .. "/plugins/openai/lua/?/init.lua;" .. package.path
local manager = require("libs.conversation-manager")
local domain = manager.domain
local function eq(a, b) assert(domain.equal(a, b), "values differ: " .. tostring(a) .. " / " .. tostring(b)) end

-- Capture the actual ChatGPT plugin stdin frames, not a re-encoding of the
-- translator request. No provider process or credentials are needed.
local adapter = require("chatgpt-provider")
local compositor = require("libs.compositors.translated-provider")
local json = nefor.json
local parity = dofile(_repo_root .. "/tests/lua/conversation-manager/compaction_parity_fixture.lua")
local provider = parity.provider
local native, published = {}, {}
local old_engine = nefor.engine
nefor.engine = {
  now = function() return "t" end,
  record_write = function(peer, payload)
    eq(peer, provider)
    native[#native + 1] = payload
    return true
  end,
  send = function(payload) published[#published + 1] = json.decode(payload).body end,
}

local function write(value) return nefor.engine.record_write(provider, json.encode(value)) end

local function native_frames(baseline_input)
  local t = adapter.translator(provider)
  native = {}
  parity.deliver_baseline(t, baseline_input, write)
  return native
end

-- Object member order is not part of the envelope contract. Array positions
-- and decoded strings (including message content) compare exactly.
local function same_json(actual, expected)
  if type(actual) ~= "table" or type(expected) ~= "table" then return actual == expected end
  if json.is_array(actual) ~= json.is_array(expected) then return false end
  for key, value in pairs(actual) do
    if not same_json(value, expected[key]) then return false end
  end
  for key in pairs(expected) do
    if actual[key] == nil then return false end
  end
  return true
end

local function same_envelope(actual, expected)
  return same_json(json.decode(actual), json.decode(expected))
end

assert(not same_envelope("[]", "{}"))

local sample = '{"options":{"a":1,"b":2},"chunks":["first ","second"]}'
assert(same_envelope(sample, '{"chunks":["first ","second"],"options":{"b":2,"a":1}}'))
assert(not same_envelope(sample, '{"options":{"a":1,"b":2}}'))
assert(not same_envelope(sample, '{"options":{"a":1,"b":2},"chunks":["first "]}'))
assert(not same_envelope(sample, '{"options":{"a":1,"b":2},"chunks":["second","first "]}'))
assert(not same_envelope(sample, '{"options":{"a":1,"b":2},"chunks":["first","second"]}'))

for _, compatible in ipairs({ true, false }) do
  local case = parity.new(compatible, json.decode('{"service_tier":"fast","opaque":{"empty":[]}}'))
  local id, event, baseline = case.id, case.event, case.baseline
  local delta, history_reader = case.delta, case.reader
  local expected = native_frames(baseline)
  eq(#expected, 1)
  local compact_body = json.decode(expected[1]).body
  eq(compact_body.kind, provider .. ".compaction.request")
  eq(compact_body.request_id, event.request_id)
  eq(compact_body.conversation_id, id)
  eq(compact_body.model, parity.model)
  eq(compact_body.trigger, "manual")
  assert(same_json(compact_body.provider_options, json.decode('{"service_tier":"fast","opaque":{"empty":[]}}')))
  local source = baseline.context
  local messages = compatible and source.tail_messages or source.messages
  assert(json.is_array(compact_body.messages))
  eq(#compact_body.messages, #messages)
  for i, entry in ipairs(messages) do eq(compact_body.messages[i].content, entry.content) end
  assert(same_json(compact_body.model_context_artifact, compatible and source.compaction.checkpoint.artifact or nil))

  local function new_compositor()
    local spec = assert(compositor.spawn_spec(provider, { "unused" }, {
      selected_provider = function() return provider end,
      translator = adapter.translator, conversations = history_reader, tool_gate = "gate",
    }))
    spec.send = write
    return spec
  end
  local function notify(spec, notification, sequence)
    local wire = domain.copy(notification); wire.sequence = sequence
    spec.to_plugin({ json.decode(json.encode({ from = "conversation-manager", body = wire })) })
  end
  local function dispatch(sequence)
    native, published = {}, {}
    notify(new_compositor(), delta, sequence)
    return native
  end
  local function assert_parity(stage)
    local accepted = assert(history_reader:accepted_compaction(id, event.request_id, event.sequence))
    assert(domain.equal(accepted, baseline), id .. ": accepted input changed after " .. stage)
    local actual = dispatch(event.sequence)
    assert(#actual == #expected, id .. ": frame count after " .. stage)
    for i, payload in ipairs(actual) do
      assert(same_envelope(payload, expected[i]), id .. ": request envelope after " .. stage
        .. "\nexpected " .. expected[i] .. "\nactual   " .. payload)
    end
  end

  assert_parity("acceptance")
  case.add_late_facts()
  local live_frames = native_frames(case.live_input())
  local differs = #live_frames ~= #expected
  for i, payload in ipairs(expected) do
    if live_frames[i] and not same_envelope(live_frames[i], payload) then differs = true end
  end
  assert(differs, "the late completion must change the live provider input")
  assert_parity("late close and tail growth")

  local spec = new_compositor()
  native, published = {}, {}
  notify(spec, delta, event.sequence)
  eq(#native, 1)
  assert(same_envelope(native[1], expected[1]))
  local commit = { from = provider, body = { kind = provider .. ".compaction.result", request_id = event.request_id,
    model = parity.model, model_context_artifact = { items = { { type = "compaction", encrypted_content = "advanced artifact" } } } } }
  spec.from_plugin({ commit, commit })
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
  native, published = {}, {}
  notify(spec, unreadable, unreadable.sequence)
  prefix_msg.completed_sequence = completed_sequence
  eq(#native, 0)
  eq(#published, 1)
  eq(published[1].kind, "conversation.context.compact.failed")
  eq(published[1].request_id, "unreadable")
  eq(published[1].error.code, "compaction_prefix_incomplete")
  case.fact("context_compaction_failed", published[1])
  eq(case.live().pending_compaction, nil)
end
nefor.engine = old_engine
