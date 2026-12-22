local root = assert(arg[1])
package.path = root .. '/examples/nefor-agent/?.lua;' .. root .. '/lua/?.lua;' .. package.path
local events = {
  ignored = { kind = 'not_for_display' },
  historical = { kind = 'shown', text = 'restored' },
  live = { kind = 'shown', text = 'Hello' },
  next = { kind = 'shown', text = 'Hello world' },
  last = { kind = 'shown', text = 'Hello world!' },
  raised = { kind = 'actor.handler_failed',
    message = 'runtime error: loop.lua:7: bug\nstack traceback:\n\tloop.lua:7: in function <loop.lua:1>' },
  raised_again = { kind = 'actor.handler_failed', message = 'runtime error: view.lua:9: a later bug' },
}
local lua_errors = {}
nefor = { bus = { on_event = function(kind, handler) lua_errors[kind] = handler end } }
package.loaded['core.json_decode'] = { owned = function(payload)
  return { type = 'event', from = 'conversation', ts = '2026-12-02T00:00:00Z', body = events[payload] }
end }
local actor = require('frontend.actor')
local ingress, fold, project, failure
local sent, published, lifecycle = {}, {}, {}
actor.install {
  connect = function(receive)
    ingress = receive
    return { send = function(frame)
      if frame.text == '!' and not failure then return nil, 'write failed' end
      assert(frame.type == nil and frame.body == nil, 'bus frames must not cross the socket')
      if frame.kind == 'close' then assert(lifecycle[#lifecycle] == 'interrupt') end
      sent[#sent + 1] = frame
      return true
    end }
  end,
  failed = function(err) failure = err end,
  fold = function(receive, dispatch) fold, project = receive, dispatch end,
  display = { shown = function(body, entry)
    assert(not entry.historical)
    return body
  end },
  model = {
    initial_state = { text = '', draft = '' },
    update = function(model, message, is_input)
      if not is_input and message.kind == 'shown' then
        assert(message._event_source == 'conversation')
        return { text = message.text, draft = model.draft }, {}
      elseif is_input and message.kind == 'input.change' then
        assert(message.target_key == 'prompt')
        return { text = model.text, draft = message.value }, {}
      elseif is_input and message.kind == 'input.submit' then
        return model, { { kind = 'publish', body = { kind = 'chat.input.submit', text = message.value } } }
      elseif is_input and message.kind == 'key.ctrl_d' then
        return model, { { kind = 'publish', body = { kind = 'interrupt' } }, { kind = 'exit' } }
      end
      return model, {}
    end,
    view = function(model)
      return { kind = 'column', children = {
        { kind = 'markdown', key = 'answer', source = model.text },
        { kind = 'text_input', key = 'prompt' },
      } }
    end,
  },
  publish = function(body)
    lifecycle[#lifecycle + 1] = body.kind
    published[#published + 1] = body
  end,
  quit = function() lifecycle[#lifecycle + 1] = 'flush' end,
}
assert(#sent == 1 and sent[1].kind == 'view')

local display = require('frontend.display')
nefor = { json = { mark_array = function(items) return items end } }
local function screen(answers, clock)
  local children = {}
  for i, answer in ipairs(answers) do children[i] = { kind = 'markdown', key = 'e' .. i, source = answer } end
  return { kind = 'row', children = {
    { kind = 'scrollable', key = 'transcript', child = { kind = 'column', children = children } },
    { kind = 'text', content = clock },
  } }
end
assert(display.update(screen({ 'one', 'two' }, '01s'), screen({ 'one', 'two' }, '01s')) == nil)
local tick = display.update(screen({ 'one', 'two' }, '01s'), screen({ 'one', 'two' }, '02s'))
assert(tick.kind == 'view' and tick.root.kind == 'row' and #tick.root.children == 2)
assert(tick.root.children[1].kind == 'kept' and tick.root.children[2].content == '02s')
local grown = display.update(screen({ 'one', 'two' }, '01s'), screen({ 'one', 'two', 'three' }, '01s'))
local list = grown.root.children[1].child.children
assert(list[1].kind == 'kept' and list[2].kind == 'kept' and list[3].source == 'three')
assert(grown.root.children[2].kind == 'kept')
local shrunk = display.update(screen({ 'one', 'two' }, '01s'), screen({ 'one' }, '01s'))
assert(#shrunk.root.children[1].child.children == 1)
-- Added text goes alone only when nothing else changed.
local both = display.update(screen({ 'one' }, '01s'), screen({ 'one more' }, '02s'))
assert(both.kind == 'view' and both.root.children[1].child.children[1].source == 'one more')
fold { payload = 'ignored' }
fold { payload = 'historical', historical = true }
fold { payload = 'live' }
fold { payload = 'next' }
local ok, err = project { from = 'conversation', body = events.last }
assert(not ok and err == 'write failed' and failure == err)
fold { payload = 'last' }
assert(#sent == 4 and sent[2].kind == 'append' and sent[2].text == 'Hello')
assert(sent[3].kind == 'append' and sent[3].key == 'answer' and sent[3].text == ' world')
assert(sent[4].kind == 'append' and sent[4].key == 'answer' and sent[4].text == '!')
assert(#published == 0)
ingress { input = { kind = 'input.change', target_key = 'prompt', value = 'ordinary input' } }
assert(#sent == 4 and #published == 0, 'ordinary editing must not echo the view')
ingress { input = { kind = 'input.submit', target_key = 'prompt', value = 'ordinary input' } }
assert(#published == 1 and published[1].kind == 'chat.input.submit' and published[1].text == 'ordinary input')
local raise = lua_errors['actor.handler_failed']
raise { payload = 'raised' }
assert(#sent == 5 and sent[5].kind == 'frontend_error')
assert(sent[5].message == 'Lua error: runtime error: loop.lua:7: bug', 'the traceback stays in the log')
raise { payload = 'raised_again' }
ingress { input = { kind = 'input.change', target_key = 'prompt', value = 'still typing' } }
assert(#sent == 5, 'the first error stays while the person types')
ingress { input = { kind = 'key.tab' } }
assert(#sent == 6 and sent[6].kind == 'frontend_error' and sent[6].message == nil)
raise { payload = 'raised_again' }
assert(#sent == 7 and sent[7].message == 'Lua error: runtime error: view.lua:9: a later bug')
ingress { input = { kind = 'key.ctrl_d', mods = { 'ctrl' } } }
assert(#sent == 9 and sent[8].message == nil and sent[9].kind == 'close')
ingress { input = { kind = 'input.submit', value = 'too late' } }
ingress { frontend_quit = true }
assert(table.concat(lifecycle, ',') == 'chat.input.submit,interrupt,flush')
fold { payload = 'live' }
raise { payload = 'raised' }
assert(#sent == 9)
