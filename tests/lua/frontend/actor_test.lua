local root = assert(arg[1])
package.path = root .. '/examples/nefor-agent/?.lua;' .. root .. '/lua/?.lua;' .. package.path
local events = {
  ignored = { kind = 'not_for_display' },
  historical = { kind = 'shown', text = 'restored' },
  live = { kind = 'shown', text = 'Hello' },
  next = { kind = 'shown', text = 'Hello world' },
  last = { kind = 'shown', text = 'Hello world!' },
}
package.loaded['core.json_decode'] = { owned = function(payload)
  return { type = 'event', from = 'conversation', ts = '2026-12-02T00:00:00Z', body = events[payload] }
end }
local actor = require('frontend.actor')
local ingress, fold
local sent, published, lifecycle = {}, {}, {}
actor.install {
  connect = function(receive)
    ingress = receive
    return { send = function(frame)
      assert(frame.type == nil and frame.body == nil, 'bus frames must not cross the socket')
      if frame.kind == 'close' then assert(lifecycle[#lifecycle] == 'interrupt') end
      sent[#sent + 1] = frame
      return true
    end }
  end,
  fold = function(receive) fold = receive end,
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
      elseif message.kind == 'key.tab' then
        error('update broke')
      elseif message.kind == 'key.f1' then
        return {broken_view = true}, {}
      elseif message.kind == 'key.f2' then
        return {text = model.text or 'recovered', draft = ''}, {}
      elseif is_input and message.kind == 'input.change' then
        assert(message.target_key == 'prompt')
        return { text = model.text, draft = message.value }, {}
      elseif is_input and message.kind == 'input.submit' then
        return model, { { kind = 'send_to', body = { kind = 'chat.input.submit', text = message.value } } }
      elseif is_input and message.kind == 'key.ctrl_d' then
        return model, { { kind = 'send_to', body = { kind = 'interrupt' } }, { kind = 'exit' } }
      end
      return model, {}
    end,
    view = function(model)
      if model.broken_view then error('view broke') end
      return { kind = 'column', children = {
        { kind = 'markdown', key = 'answer', source = model.text },
        { kind = 'text_input', key = 'prompt', value = model.draft },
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
fold { payload = 'ignored' }
fold { payload = 'historical', historical = true }
fold { payload = 'live' }
fold { payload = 'next' }
fold { payload = 'last' }
assert(#sent == 4 and sent[2].kind == 'append' and sent[2].text == 'Hello')
assert(sent[3].kind == 'append' and sent[3].key == 'answer' and sent[3].text == ' world')
assert(sent[4].kind == 'append' and sent[4].key == 'answer' and sent[4].text == '!')
assert(#published == 0)
ingress { input = { kind = 'input.change', target_key = 'prompt', value = 'ordinary input' } }
assert(#sent == 5 and sent[5].kind == 'view' and sent[5].root.children[2].value == 'ordinary input')
assert(sent[5].root.children[1].source == 'Hello world!' and #published == 0)
ingress { input = { kind = 'input.submit', target_key = 'prompt', value = 'ordinary input' } }
assert(#published == 1 and published[1].kind == 'chat.input.submit' and published[1].text == 'ordinary input')
ingress { input = { kind = 'key.f1' } }
assert(sent[6].kind == 'frontend_error' and sent[6].message:match('view broke'))
ingress { input = { kind = 'key.tab' } }
assert(sent[7].kind == 'frontend_error' and sent[7].message:match('update broke'))
ingress { input = { kind = 'input.submit', target_key = 'prompt', value = 'after errors' } }
assert(sent[8].kind == 'frontend_error' and sent[8].message:match('view broke'))
assert(#published == 2 and published[2].text == 'after errors')
ingress { input = { kind = 'key.f2' } }
assert(sent[9].kind == 'view' and sent[9].root.children[1].source == 'recovered')
assert(sent[10].kind == 'frontend_error' and sent[10].message == nil)
ingress { input = { kind = 'key.ctrl_d', mods = { 'ctrl' } } }
assert(#sent == 11 and sent[11].kind == 'close')
ingress { input = { kind = 'input.submit', value = 'too late' } }
ingress { frontend_quit = true }
assert(table.concat(lifecycle, ',') == 'chat.input.submit,chat.input.submit,interrupt,flush')
fold { payload = 'live' }
assert(#sent == 11)
