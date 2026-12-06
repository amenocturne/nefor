local root = assert(arg[1])
package.path = root .. '/examples/nefor-agent/?.lua;' .. root .. '/lua/?.lua;' .. root .. '/lua/?/init.lua;' .. package.path

-- Exercise both stock frontend adapters in process, substituting only the
-- native I/O and JSON. Provider request admission is tested separately.
local frames, direct, private = {}, {}, {}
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
    check_ncp_envelope = function() return true end,
    deliver = function(name, payload)
      assert(name == 'nefor-tui'); direct[#direct + 1] = decode(payload)
    end,
    deliver_batch = function(name, payloads)
      assert(name == 'nefor-tui')
      direct.protected = true
      for _, payload in ipairs(payloads) do direct[#direct + 1] = decode(payload) end
    end,
  },
  bus = { on_fold = function(callback) fold = callback end, on_event = function() end },
  process = { spawn = function(spec)
    assert(spec.cmd == 'connector' and spec.args[1] == 'channel')
    return { write_stdin = function(_, line)
      private[#private + 1] = decode(line:sub(1, -2)); return true
    end }
  end },
}
local notices = require('frontend.retry_notice')
local bridge = require('libs.compositors.chat_bridge')
local session = require('nefor.session_protocol')
local provider = require('nefor.provider_protocol')
local chat = require('nefor.chat_protocol')
local providers = { ['mock-provider'] = true }
local project = notices.direct_project(providers)
local route = notices.route(function() return true end)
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
  assert(frame.from == 'mock-provider' and frame.ts == 'stamp' and frame.type == 'event')
  local expected = { kind = chat.toast.kind, id = phase, request_id = phase, provider = 'mock-provider',
    text = 'safe ' .. phase, level = 'warn', ttl_ms = 1525 }
  for k, v in pairs(expected) do assert(frame.body[k] == v, k) end
  for k in pairs(frame.body) do assert(expected[k] ~= nil, 'unexpected frontend field: ' .. k) end
end

-- Normal delivery projects on the original report, without mutating it. The
-- same batch stays protected if a lifecycle frame is interleaved.
local spec = bridge.spawn_spec({ 'mock-tui' }, nil, nil, project)
spec.to_plugin({ attempt, opening, round, legacy })
assert(direct.protected and #direct == 4 and direct[2].body.kind == session.session_start.kind)
check(direct[1], 'attempt'); check(direct[3], 'round')
assert(direct[4].body == legacy.body and attempt.body.failure_message == 'private diagnostic')
for _, bad in ipairs { report('round', { message = '' }), report('round', { delay_ms = math.huge }),
  report('round', { delay_ms = -1 }), report('round', { provider = 'another' }) } do
  spec.to_plugin({ bad })
end
-- Finite but unreasonably large durations must not wrap on the TUI clock.
assert(project(report('round', { delay_ms = math.maxinteger - 1500 })) == nil)
local display_limit = (1 << 53) - 1
local edge = assert(project(report('round', { delay_ms = display_limit - 1500 }))).body
assert(edge.ttl_ms == display_limit)
local widget = assert(loadfile(root .. '/plugins/nefor-tui/lua/widget/toast.lua'))()
local clock = 42000
local entry = { started_at_ms = clock, ttl_ms = edge.ttl_ms }
assert(not widget.is_expired(entry, clock))
assert(widget.is_expired(entry, clock + display_limit))

local wrong_source, directed, saved = report('round'), report('round'), report('round')
wrong_source.from = 'another'; directed.original_broadcast_step = false; saved.replay = true
spec.to_plugin({ wrong_source, directed, saved })
assert(#direct == 4, 'only a live admitted attempt or round may become a new toast')

-- Receipt preparation and runtime use the same projected body. An absent
-- attach/replay wire MUST NOT fall back to encoding the raw provider report.
local prepare = bridge.prepare_wires(route, project)()
local function prepared(event) return assert(prepare(encode(event), nil, false, function() end)) end
local live = prepared(attempt)
assert(live.step and live.attach == false)
check(decode(live.step), 'attempt')
assert(not route(attempt, 'nefor-tui', 'attach') and route(legacy, 'nefor-tui', 'attach'))
local identity = { session_id = 'saved', producer_id = 'recorder', resume_id = 'resume', request_id = 'open' }
local start = session.session_start(identity); start.from_resume = true
assert(prepared(env(start, 'sessions')).step)
assert(prepared(env(session.replay_start(identity), 'sessions')).step)
local replayed = prepared(round)
assert(replayed.step == false and replayed.attach == false)
assert(prepared(legacy).step, 'existing legacy toast wire is retained in replay')
assert(prepared(env(session.replay_end(identity), 'sessions')).step)
local between = prepared(round)
assert(between.step and between.attach == false)
check(decode(between.step), 'round')
local cached = bridge.spawn_spec({ 'mock-tui' }, nil, { wire = function(e)
  return e == attempt and live.step or false
end }, project)
cached.to_plugin({ attempt, round })
assert(#direct == 5); check(direct[5], 'attempt')

-- This is a notice projection, not a provider traffic filter. Keep ordinary
-- direct traffic and the legacy retry vocabulary unchanged on live or attach.
local text_delta = report('other', { event = 'text_delta', text = 'ordinary provider output' })
local other_retry = report('other')
local decision = report('round', { event = 'retry_decision' })
spec.to_plugin({ text_delta, other_retry, decision })
assert(#direct == 8 and direct[6].body == text_delta.body
  and direct[7].body == other_retry.body and direct[8].body == decision.body)
for _, message in ipairs { text_delta, other_retry, decision } do
  local wires = prepared(message)
  assert(wires.step and wires.attach and route(message, 'nefor-tui', 'attach'))
  assert(decode(wires.step).body == message.body and decode(wires.attach).body == message.body)
end

-- Private delivery shares live admission, keeps deferred neighbor order, and
-- never hands the retry report (or its diagnostics) to the connector.
require('frontend.example_agent').install {
  command = 'connector', channel = 'channel', provider_peers = providers, tool_gate = 'gate',
  validate_import = error, shutdown = error,
  sessions = { producer_id = function() return 'recorder' end, current_id = function() return 's' end },
}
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
print('retry_notice: safe live projection, protected order, attach/replay suppression and legacy parity passed')
