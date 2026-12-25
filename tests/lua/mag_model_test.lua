local model = require('nodes.model_prompt')
local sent, cursor = {}, 0
local receive = model.new(function(body) sent[#sent + 1] = body end)
local function fire(id)
  receive { kind = 'graph.node.model_prompt', run_id = 'r', node_id = 'n', firing_id = id, context = { scope = 's' },
    input = { constructor = 'Left', value = 'question' }, params = { system = '', provider = 'p',
      model = 'm', reasoning_effort = { present = false, value = '' }, tool_approval_policy = { constructor = 'ReadOnly' } } }
end
local function cancel()
  receive { kind = 'graph.node.cancel', run_id = 'r', node_id = 'n', reason = 'interrupt' }
end
local function take(kind)
  cursor = cursor + 1
  local body = assert(sent[cursor])
  assert(body.kind == kind, body.kind)
  return body
end
local function record(kind)
  local fact = take('conversation.fact.append').fact
  assert(fact.kind == kind, fact.kind)
  fact.sequence = cursor
  receive { kind = 'conversation.fact.recorded', event = fact }
end
local function input()
  record('turn_started')
  record('message_started')
  record('content_chunk_appended')
  record('message_completed')
end
local function done(id, tag)
  local body = take('graph.node.done')
  assert(body.firing_id == id and body.outputs[1].value.constructor == tag)
  return body.outputs[1].value.value
end
local function event(request, name, text)
  receive { kind = 'conversation.provider.event', conversation_id = request.conversation_id,
    provider = 'p', request_id = request.request_id, event = name, text = text }
end

fire('a')
fire('b')
cancel()
record('created')
input()
record('turn_interrupted')
done('a', 'Error')
done('b', 'Error')
fire('c')
input()
local first = take('conversation.provider.invoke.request')
cancel()
assert(take('conversation.provider.cancel.request').request_id == first.request_id)
record('turn_interrupted')
done('c', 'Error')
fire('d')
input()
local second = take('conversation.provider.invoke.request')
assert(first.conversation_id == second.conversation_id and first.request_id ~= second.request_id)
event(first, 'completed', 'stale')
event(second, 'tool_call')
event(second, 'completed', '')
record('turn_failed')
assert(done('d', 'Error').reason.value.message:find('unexpected tool calls'))
local function answer(id)
  fire(id)
  input()
  local request = take('conversation.provider.invoke.request')
  event(request, 'text_delta', 'part')
  event(request, 'completed', 'partial')
  return request
end
local function assistant_receipts()
  record('message_started')
  record('content_chunk_appended')
  record('content_chunk_appended')
end

local early = answer('before-receipts')
cancel()
event(early, 'completed', 'duplicate')
assistant_receipts()
record('message_completed')
record('turn_interrupted')
done('before-receipts', 'Error')

local late = answer('e')
event(late, 'completed', 'duplicate')
assistant_receipts()
assert(#sent == cursor + 1, 'turn closed before the assistant message receipt')
record('message_completed')
cancel()
assert(#sent == cursor + 1, 'result published before the turn receipt')
record('turn_completed')
assert(done('e', 'Ok') == 'partial')
assert(cursor == #sent)
