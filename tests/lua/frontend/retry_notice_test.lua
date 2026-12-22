local root = assert(arg[1])
package.path = root .. '/examples/nefor-agent/?.lua;' .. root .. '/lua/?.lua;' .. root .. '/lua/?/init.lua;' .. package.path

-- Exercise the stock frontend adapter in process, substituting only the
-- frontend model, native I/O and JSON. Provider admission is tested separately.
local frames, private = {}, {}
local function encode(body)
  frames[#frames + 1] = body
  return tostring(#frames)
end
local function decode(payload) return assert(frames[tonumber(payload)], payload) end
local fold
nefor = {
  json = { encode = encode, decode = decode },
  log = { error = error },
  engine = {
    now = function() return 'now' end, check_frame = function() return true end,
  },
  bus = { on_fold = function(callback) fold = callback end, on_event = function() end },
  process = { connect_unix_lines = function(channel)
    assert(channel == 'channel')
    return function(line)
      assert(decode(line:sub(1, -2)).kind == 'view'); return true
    end
  end },
}
local notices = require('frontend.retry_notice')
local session = require('nefor.session_protocol')
local provider = require('nefor.provider_protocol')
local chat = require('nefor.chat_protocol')
local providers = { ['mock-provider'] = true }
local function env(body, from)
  return { type = 'event', from = from or 'mock-provider', ts = 'stamp',
    body = body, original_broadcast_step = true }
end
local function report(phase, patch)
  local b = provider.event_reported { event = 'retry', phase = phase,
    request_id = phase, provider = 'mock-provider', message = 'safe ' .. phase, delay_ms = 25,
    failure_message = 'private diagnostic', result = 'private result' }
  for key, v in pairs(patch or {}) do b[key] = v end
  return env(b)
end
local attempt, round = report('attempt'), report('round')
local legacy = env(chat.toast { id = 'legacy', text = 'legacy', ttl_ms = 500 })
local opening = env(session.session_start { session_id = 's', producer_id = 'recorder' }, 'sessions')
opening.session_control = opening.body.kind

local function check(frame, phase)
  assert(frame.from == 'mock-provider')
  local expected = { kind = chat.toast.kind, id = phase, request_id = phase, provider = 'mock-provider',
    text = 'safe ' .. phase, level = 'warn', ttl_ms = 1525 }
  for k, v in pairs(expected) do assert(frame.body[k] == v, k) end
  for k in pairs(frame.body) do assert(expected[k] ~= nil, 'unexpected frontend field: ' .. k) end
end

-- Only an eligible report becomes a toast, and its duration never wraps the
-- TUI clock.
for _, bad in ipairs { report('round', { message = '' }), report('round', { delay_ms = math.huge }),
  report('round', { delay_ms = -1 }), report('round', { delay_ms = math.maxinteger - 1500 }) } do
  assert(notices.toast(bad.body) == nil)
end
local display_limit = (1 << 53) - 1
local edge = assert(notices.toast(report('round', { delay_ms = display_limit - 1500 }).body))
assert(edge.ttl_ms == display_limit)
local widget = require('libs.tui.widget.toast')
local clock = 42000
local entry = { started_at_ms = clock, ttl_ms = edge.ttl_ms }
assert(not widget.is_expired(entry, clock))
assert(widget.is_expired(entry, clock + display_limit))
local wrong_source = report('round'); wrong_source.from = 'another'

-- Private delivery shares live admission, keeps deferred neighbor order, and
-- never hands the retry report (or its diagnostics) to the model.
local frontend = require('frontend.example_agent').new {
  model = {
    initial_state = false,
    view = function() return { kind = 'text', content = '' } end,
    update = function(state, message)
      local from = message._event_source
      message._event_source = nil
      private[#private + 1] = { from = from, body = message }
      return state, {}
    end,
  },
  channel = 'channel', provider_peers = providers, tool_gate = 'gate',
  validate_import = error, shutdown = error,
  sessions = { producer_id = function() return 'recorder' end, current_id = function() return 's' end },
}
frontend.start()
local function feed(e, flags)
  local row = flags or {}; row.origin = 'step'; row.payload = encode(e); fold(row)
end
feed(attempt)
feed(legacy)
assert(#private == 0)
feed(opening)
feed(round)
assert(#private == 4 and private[1].body.kind == session.session_start.kind)
check(private[2], 'attempt'); check(private[4], 'round')
for k, v in pairs(legacy.body) do assert(private[3].body[k] == v, k) end
feed(round, { historical = true }); feed(round, { target = 'nefor-tui' }); feed(wrong_source)
feed(report('round', { provider = 'another' })); feed(report('round', { event = 'retry_decision' }))
assert(#private == 4)
assert(notices.ttl_ms({ delay_ms = 30000 }) > 30000, 'the notice outlives the wait')
assert(notices.ttl_ms({}) == notices.ttl_ms(nil) and notices.ttl_ms(nil) > 0)
print('retry_notice: eligible toasts and private live projection passed')
