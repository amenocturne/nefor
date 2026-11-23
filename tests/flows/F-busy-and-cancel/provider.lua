local mock = require('libs.mock-provider')

local original = 'Finish before taking the follow-up'
local deferred = 'Next turn please'
local original_answer = 'Original turn finished without follow-up'
local steering = 'Read the fixture before answering'
local follow_up = 'Use the follow-up now'
local awaiting_steered_continuation = false
local grouping_lead = 'Finish before taking both follow-ups'
local grouping_answer = 'Lead finished before the grouped follow-ups'
local grouped = 'Queue the copper note\nQueue the silver note'
local awaiting_grouped_turn = false

local function count(messages, role, text)
  local matches = 0
  for _, message in ipairs(messages) do
    if message.role == role and message.content == text then matches = matches + 1 end
  end
  return matches
end

local function read_brass(message)
  if not message or message.role ~= 'tool' or message.name ~= 'read_file' then return false end
  local content = type(message.content) == 'string' and message.content or nefor.json.encode(message.content)
  return content:find('brass', 1, true) ~= nil
end

-- Render the first reasoning chunk while that request is still in flight.
-- The pace between chunks leaves time to queue text and press Esc before the tool round.
local function in_flight(label)
  return {reasoning = {label, '…'}}
end

local function read_fixture(label)
  return mock.tool_call('read_file', {path = 'busy-tool-fixture.txt'}, in_flight(label))
end

mock.serve {pace_ms = 3000, chunk_codepoints = 1000, respond = function(request)
  local messages = request.messages
  local last = messages[#messages]

  if awaiting_grouped_turn then
    awaiting_grouped_turn = false
    local answer = messages[#messages - 1]
    local lead = messages[#messages - 2]
    if lead and lead.role == 'user' and lead.content == grouping_lead
        and answer.role == 'assistant' and answer.content == grouping_answer
        and last.role == 'user' and last.content == grouped then
      return mock.text('Copper and silver arrived as one next-turn message')
    end
    return mock.error('Expected one newline-joined user message after the lead answer')
  end

  -- Only the very next request may answer successfully; a later queued turn
  -- must not pass just because its history also contains the earlier tool result.
  if awaiting_steered_continuation then
    awaiting_steered_continuation = false
    if read_brass(messages[#messages - 1]) and last.role == 'user' and last.content == follow_up
        and count(messages, 'user', follow_up) == 1 then
      return mock.text('Same turn answered after reading brass.')
    end
    return mock.error('Expected the tool result and one steered follow-up on the next request')
  end

  if last.role == 'user' then
    if last.content == 'Check lead recovery' then return mock.text('Lead recovery answered') end
    if last.content == 'Hold this lead turn' then
      return mock.text('The delayed turn finished normally', {delay_ms = 15000})
    end
    if last.content == 'Hold for queue restoration' then
      return mock.text('The restoration request was not stopped', in_flight('Restoration request in flight'))
    end
    if last.content == 'Keep working through one Esc' then
      return mock.text('Lead answered after one Esc', in_flight('No-queue request in flight'))
    end
    if last.content == original and count(messages, 'user', deferred) == 0 then
      return read_fixture('Unsteered request in flight')
    end
    if last.content == deferred and count(messages, 'assistant', original_answer) == 1 then
      return mock.text('Queued follow-up answered in a new turn')
    end
    if last.content == grouping_lead then
      awaiting_grouped_turn = true
      return mock.text(grouping_answer, in_flight('Grouping request in flight'))
    end
    if last.content == steering and count(messages, 'user', follow_up) == 0 then
      awaiting_steered_continuation = true
      return read_fixture('Steering request in flight')
    end
  end

  if read_brass(last) and count(messages, 'user', original) == 1 and count(messages, 'user', deferred) == 0 then
    return mock.text(original_answer)
  end
  return mock.error('Unexpected request in busy fixture')
end}
