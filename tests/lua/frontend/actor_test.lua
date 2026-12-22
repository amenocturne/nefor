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
        return model, { { kind = 'send_to', body = { kind = 'chat.input.submit', text = message.value } } }
      elseif is_input and message.kind == 'key.ctrl_d' then
        return model, { { kind = 'send_to', body = { kind = 'interrupt' } }, { kind = 'exit' } }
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
ingress { input = { kind = 'key.ctrl_d', mods = { 'ctrl' } } }
assert(#sent == 5 and sent[5].kind == 'close')
ingress { input = { kind = 'input.submit', value = 'too late' } }
ingress { frontend_quit = true }
assert(table.concat(lifecycle, ',') == 'chat.input.submit,interrupt,flush')
fold { payload = 'live' }
assert(#sent == 5)
