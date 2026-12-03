local root = assert(arg[1])
package.path = root .. '/examples/nefor-agent/?.lua;' .. root .. '/lua/?.lua;' .. package.path
local events = {
  ignored = { kind = 'not_for_display' },
  historical = { kind = 'shown', text = 'restored' },
  live = { kind = 'shown', text = 'live' },
}
package.loaded['core.json_decode'] = { owned = function(payload)
  return { type = 'event', from = 'conversation', ts = '2026-12-02T00:00:00Z', body = events[payload] }
end }
local actor = require('frontend.actor')
local ingress, fold
local sent, published, switches = {}, {}, {}
local quit = false
actor.install {
  connect = function(receive)
    ingress = receive
    return { send = function(frame) sent[#sent + 1] = frame; return true end }
  end,
  fold = function(receive) fold = receive end,
  display = { shown = function(body, entry)
    return { kind = 'shown', text = body.text, historical = entry.historical }
  end },
  inputs = { submit = function(input) return { kind = 'chat.input.submit', text = input.text } end },
  publish = function(body) published[#published + 1] = body end,
  quit = function()
    assert(#published == 1 and published[1].kind == 'chat.input.submit')
    quit = true
  end,
  switch = function(request) switches[#switches + 1] = request end,
}
fold({ payload = 'ignored' })
fold({ payload = 'historical', historical = true })
fold({ payload = 'live' })
assert(#sent == 1 and sent[1].body.text == "live" and not sent[1].body.historical)
for _, frame in ipairs(sent) do
  assert(frame.type == 'event' and frame.from == 'conversation' and frame.ts == '2026-12-02T00:00:00Z')
end
assert(#published == 0)
ingress({ input = { kind = 'submit', text = 'ordinary input' } })
assert(#published == 1 and published[1].kind == 'chat.input.submit' and published[1].text == 'ordinary input')
ingress({ next_session = { permission_mode = 'auto' } })
ingress({ next_session = { resume = 'chosen', permission_mode = 'yolo' } })
assert(#published == 1 and #switches == 2 and not switches[1].resume and switches[2].resume == 'chosen')
assert(switches[1].permission_mode == 'auto' and switches[2].permission_mode == 'yolo')
ingress({ frontend_quit = true })
assert(quit and #published == 1 and #switches == 2)
fold({ payload = 'live' })
assert(#sent == 1)
