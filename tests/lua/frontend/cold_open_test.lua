local root = assert(arg[1])
package.path = root .. '/examples/nefor-agent/?.lua;' .. root .. '/lua/?.lua;' .. root .. '/lua/?/init.lua;' .. package.path

-- Use the actual domain fold, canonical projection and controller. Mock only
-- JSON encoding/decoding and TUI/child process primitives.
local payloads = {}
nefor = { json = { decode = function(payload) return assert(payloads[payload], payload) end } }
tui = { now_ms = function() return 0 end }
package.preload['nefor-tui'] = function()
  local nil_sentinel = {}
  return { widget = {}, util = { NIL = nil_sentinel, shallow_merge = function(base, patch)
    local out = {}
    for key, value in pairs(base) do out[key] = value end
    for key, value in pairs(patch) do
      if value == nil_sentinel then out[key] = nil else out[key] = value end
    end
    return out
  end } }
end

local cold_open = require('frontend.cold_open')
local manager = require('libs.conversation-manager')
local projection = require('libs.conversation-manager.projection')
local protocol = require('nefor.conversation_protocol')
local sessions = require('nefor.session_protocol')
local chat = require('nefor.chat_protocol')
local graph = require('nefor.graph_protocol')
local restore = require('chat.restore_contract')
local input_count = 0
local dispatch = require('libs.chat.dispatch')
local update = require('chat.private_switch').wrap(require('libs.chat.controller').build {
  handler_groups = { dispatch.group('submit probe', { ['input.submit'] = function(_, state)
    input_count = input_count + 1
    return state, {}
  end }) },
}, require('chat.slash'))

local function envelope(from, body, ts)
  return { type = 'event', from = from, ts = ts or 'saved', body = body }
end
local rows = {}
local function save(from, body, target, historical)
  local key = tostring(#rows + 1)
  payloads[key] = envelope(from, body)
  rows[#rows + 1] = { origin = 'step', target = target, payload = key, historical = historical ~= false }
end

local store = manager.new()
local count = 0
local function record(id, kind, fact)
  count = count + 1
  fact = fact or {}
  fact.kind, fact.conversation_id, fact.event_id = kind, id, 'fact-' .. count
  local folded, failure, _, recorded = store:append(fact)
  assert(folded, failure and failure.code)
  local body = protocol.fact_recorded { event = recorded, session_id = 'saved-session' }
  save('conversation-manager', body)
  return body
end
local function message(id, message_id, role, text)
  record(id, 'message_started', { message_id = message_id, role = role })
  record(id, 'content_chunk_appended', { message_id = message_id, chunk = { kind = 'text', data = text } })
  record(id, 'message_completed', { message_id = message_id })
end
local function lead_messages()
  return projection.transcript(store:peek('lead')).messages
end

local function lifecycle(kind, generation)
  return envelope('sessions', kind {
    session_id = 'saved-session', producer_id = 'producer-' .. generation,
    request_id = 'request-' .. generation, resume_id = 'resume-' .. generation,
    from_resume = kind == sessions.session_start and true or nil,
  }, generation)
end
local opening = lifecycle(sessions.session_start, 'fresh')
local done = lifecycle(sessions.resume_ended, 'fresh')
local stale_done = lifecycle(sessions.resume_ended, 'old')
local function run(run_id)
  return graph.run_started { session_id = 'saved-session', run_id = run_id, scope = 'reused-scope', principal = 'lead' }
end
local function notice(id, run_id, text)
  return chat.instruction_notice {
    notice_id = id, path = '/missing/AGENTS.md', dir = '/missing', text = text,
    invocation = {
      session_id = 'saved-session', run_id = run_id, run_scope = 'reused-scope',
      principal = 'lead', actor_id = 'actor', capability_id = 'reused-scope/invoke',
    },
  }
end

save('sessions', lifecycle(sessions.session_start, 'old').body)
save('mag', run('old-run'))
save('sessions', stale_done.body)
record('lead', 'created', { provenance = { surface = 'lead' } })
record('worker', 'created')
record('lead', 'active_selected')
record('worker', 'active_selected')
message('worker', 'worker-output', 'assistant', 'not the lead')
message('lead', 'first', 'user', 'real prompt')
save('engine', notice('saved-first', 'old-run', 'Recorded first text'))
message('lead', 'answer', 'assistant', 'real answer')
message('lead', 'removed', 'user', 'discarded draft')
local before_rewind = lead_messages()
record('lead', 'rewind_committed', { target_history_id = before_rewind[3].history_id,
  expected_head = before_rewind[3].history_id })
assert(store:peek('lead').pending_edit.text == 'discarded draft')
save('sessions', lifecycle(sessions.session_start, 'later').body)
save('engine', notice('stale-binding', 'old-run', 'old producer binding must not admit this'))
save('mag', run('later-run'))
save('engine', notice('saved-first', 'later-run', 'duplicate across producers'))
save('engine', notice('saved-second', 'later-run', 'Recorded second text'))
save('engine', { kind = 'chat.message', text = 'old notice screen update' })
save('engine', { kind = 'chat.input.submit', text = 'never queued' })
save('conversation-manager', protocol.snapshot { conversation_id = 'worker', found = true })
save('conversation-manager', protocol.projection_delta { conversation_id = 'lead', change = { kind = 'old_screen' } })
save('lead-workflow', { kind = 'chat.graph_result.append', run_id = 'not-a-fact' })
local selected = record('lead', 'active_selected')
save('conversation-manager', protocol.fact_recorded { event = selected.event, duplicate = true })
local impostor = protocol.fact_recorded { event = { kind = 'created', conversation_id = 'impostor' } }
save('engine', impostor)
save('conversation-manager', impostor, 'directed')
done.body.replayed = #rows
local function no_artifact_read()
  error('restoration attempted artifact I/O')
end
io.open, io.input, io.lines, io.read, io.popen = no_artifact_read, no_artifact_read,
  no_artifact_read, no_artifact_read, no_artifact_read
nefor.fs = setmetatable({}, { __index = function() return no_artifact_read end })

local function collect(frame_rows, open_env, done_env)
  local frames = {}
  local send, err = cold_open.prepare(frame_rows, open_env, done_env, nil, function(frame) return frame end)
  if not send then return frames, nil, err end
  local ok
  ok, err = send(function(frame)
    frames[#frames + 1] = frame
    return true
  end)
  return frames, ok, err
end
local empty_done = lifecycle(sessions.resume_ended, 'fresh')
empty_done.body.replayed = 0
local empty, sent = collect({}, opening, empty_done)
assert(sent and #empty == 2, 'empty session needs only the new lifecycle pair')
local rejected, matched = collect(rows, opening, stale_done)
assert(not matched and #rejected == 0)
local mismatch, covered = collect(rows, opening, empty_done)
assert(not covered and #mismatch == 0)

local frames, full_sent = collect(rows, opening, done)
assert(full_sent and #frames == count + 4)
assert(frames[1].body == opening.body and frames[1].ts == 'fresh')
local completion = frames[#frames]
assert(completion.from == done.from and completion.ts == done.ts and completion.body == done.body)
local initial = { entries = {}, runs = {}, usage = {}, input_value = '' }
local state = initial
local function apply(body, source)
  local msg = { _event_source = source }
  for key, value in pairs(body) do msg[key] = value end
  local effects
  state, effects = update(msg, state)
  assert(#effects == 0, 'restoration and notices are display-only')
end
local receipt = restore.identity(opening.body)
receipt.kind = restore.terminal_mag
receipt.runs = { { run_id = 'mag-run-restored', run_name = 'verified run', status = 'success',
  nodes = { { path = { 'group' }, status = 'done', display_count = 1 }, { path = { 'group', 'produce' }, status = 'done', display_count = 256 } } } }
apply(receipt, 'frontend')
assert(state == initial)
apply(frames[2].body, frames[2].from) -- data before start is stale
local good_update = update
update = require('chat.private_switch').wrap(require('libs.chat.controller').build {}, require('chat.slash'))
apply(opening.body, opening.from)
assert(state.resume_opening)
apply({ kind = restore.failed, _restore = restore.identity(opening.body), message = 'interrupted' }, 'frontend')
apply(done.body, done.from)
apply(receipt, 'frontend')
assert(next(state.runs) == nil and not state.completed_resume_id)
update, state = good_update, initial
local admitted = 0
for index, frame in ipairs(frames) do
  assert(frame.type == 'event')
  if index > 1 then
    assert(state.replay_mode and state.resume_opening and #state.entries == 0)
    assert(next(state.conversation_projection.facts.conversations) == nil)
    apply({kind = 'input.submit'})
    assert(input_count == 0)
  end
  if frame == completion then
    apply(receipt, 'frontend') -- no adoption before the conversation commits
    assert(next(state.runs) == nil)
    apply(stale_done.body, 'sessions')
    apply(frame.body, 'engine')
    assert(state.resume_opening and #state.entries == 0)
  elseif index > 1 then
    assert(require('libs.sessions.replay').same_opening(opening.body, frame.body._restore))
    if frame.body.kind == protocol.fact_recorded.kind then
      admitted = admitted + 1
      assert(frame.body.event.event_id == 'fact-' .. admitted)
      local stale = protocol.fact_recorded { event = impostor.event, _restore = stale_done.body }
      apply(stale, frame.from)
    else
      assert(frame.body.kind == restore.notice)
    end
    apply(opening.body, 'sessions') -- duplicated start must not reset the fold
  end
  apply(frame.body, frame.from)
end
assert(admitted == count)
assert(next(state.conversation_projection.facts.rewinds) == nil, 'cold rewind must not retain a checkpoint')
assert(state.conversation_projection.facts.conversations.lead.pending_edit.text == 'discarded draft')
apply({kind = 'input.submit'})
assert(input_count == 1, 'accepted done reopens input')
assert(not state.replay_mode and not state.resume_opening and not state.resume_loading)
assert(state.input_value == '' and not state.pending and not state.pending_rewind)
assert(state.conversation_id == 'lead' and #state.entries == 4)
assert(state.entries[1].text == 'real prompt' and state.entries[2].text == 'real answer')
local first, second = state.entries[3], state.entries[4]
assert(first.kind == 'agents_md' and first.notice_id == 'saved-first' and first.text == 'Recorded first text')
assert(first.path == '/missing/AGENTS.md' and first.dir == '/missing')
assert(second.kind == 'agents_md' and second.notice_id == 'saved-second' and second.text == 'Recorded second text')
assert(next(state.runs) == nil and next(state.scope_to_run) == nil, 'historical runs must not register live')
local unmodified = state
local function reject(patch, source)
  local changed = {}
  for key, value in pairs(receipt) do changed[key] = value end
  for key, value in pairs(patch) do changed[key] = value end
  apply(changed, source or 'frontend')
  assert(state == unmodified)
end
reject({}, 'mag')
for _, key in ipairs({ 'session_id', 'producer_id', 'request_id', 'resume_id' }) do
  reject({ [key] = 'stale' })
end
reject({ runs = {} }) -- a matching empty receipt must not consume this opening
local witness = receipt.runs[1]
reject({ runs = { witness, witness } })
reject({ runs = { [2] = witness } })
local overflow = {}
for i = 1, 65 do overflow[i] = { run_id = 'mag-run-' .. i, run_name = 'run', status = 'success', nodes = {} } end
reject({ runs = overflow })
local nodes = {}
for i = 1, 65 do nodes[i] = { path = { 'node-' .. i }, status = 'done', display_count = 0 } end
reject({ runs = { { run_id = witness.run_id, run_name = witness.run_name, status = 'success', nodes = nodes } } })
reject({ runs = { { run_id = witness.run_id, run_name = ('x'):rep(257), status = 'success', nodes = {} } } })
reject({ runs = { { run_id = witness.run_id, run_name = witness.run_name, status = 'success', nodes = {}, output = 'private' } } })
local function reject_nodes(logical)
  reject({ runs = { { run_id = witness.run_id, run_name = witness.run_name, status = 'success', nodes = logical } } })
end
reject_nodes({ { id = 'runtime-secret', status = 'done', display_count = 0 } })
reject_nodes({ { path = { 'missing', 'parent' }, status = 'done', display_count = 0 } })
reject_nodes({ witness.nodes[1], witness.nodes[1] })
reject_nodes({ { path = { "escaped" .. string.char(27) }, status = "done" } })
reject_nodes({ { path = { 'visible' }, status = 'done', display_count = 0, members = { 'private' } } })
reject_nodes({ { path = { 'visible' }, status = 'running' } })
local wide, large, deep = {}, {}, {}
for i = 1, 33 do
  wide[i] = { path = { 'node-' .. i }, status = 'done', display_count = 0 }
  large[i] = { path = { ('x'):rep(252) .. tostring(i) }, status = 'done', display_count = 0 }
end
-- Avoid tripping the sibling bound in the aggregate-size probe.
large[33].path = { large[1].path[1], large[33].path[1] }
for i = 1, 9 do
  local path = {}
  for j = 1, i do path[j] = 'node' end
  deep[i] = { path = path, status = 'done', display_count = 0 }
end
for _, bad_count in ipairs({ -1, 257, 1.5, '2' }) do
  reject_nodes({ { path = { 'visible' }, status = 'done', display_count = bad_count } })
end
reject_nodes({ { path = { 'visible' }, status = 'done' } })
reject_nodes({ { path = { 'group' }, status = 'done', display_count = 2 }, witness.nodes[2] })
reject_nodes({ witness.nodes[2], witness.nodes[1], { path = { 'another' }, status = 'done', display_count = 1 } })
reject_nodes(wide)
reject_nodes(large)
reject_nodes(deep)
apply(receipt, 'frontend')
local restored = assert(state.runs[witness.run_id])
assert(restored.completed_at_ms == 0 and restored.status == 'success' and next(restored.nodes) == nil)
local groups = require('nefor.mag_run_projection').build_nodes(restored)
assert(#groups == 1 and groups[1].name == 'group' and groups[1].status == 'done')
assert(groups[1].children[1].name == 'produce' and groups[1].children[1].status == 'done')
assert(groups[1].display_count == 1 and groups[1].children[1].display_count == 256)
assert(next(state.scope_to_run) == nil and next(state.node_previews) == nil)
unmodified = state
reject({ runs = { overflow[1] } }) -- valid but duplicate receipt
apply(completion.body, completion.from)
apply(frames[2].body, frames[2].from)
apply(notice('not-live', 'later-run', 'historical binding must not validate a live notice'), 'engine')
assert(#state.entries == 4)

-- A new live producer can reuse an old scope without inheriting or poisoning
-- the bindings. The restored IDs still participate in transcript deduplication.
apply(run('live-run'), 'mag')
assert(state.runs['live-run'] and state.scope_to_run['reused-scope'] == 'live-run')
apply(notice('saved-first', 'live-run', 'duplicate restored ID'), 'engine')
assert(#state.entries == 4)
apply(notice('live', 'live-run', 'New live text'), 'engine')
assert(#state.entries == 5 and state.entries[5].kind == 'agents_md' and state.entries[5].text == 'New live text')

-- Compose the real engine-side frontend and TUI-side controller. Queue all
-- connector writes, but pause delivery just before the completion frame:
-- the sender can be active while the receiver still has no committed view.
do
  local original_encode, original_scroll = nefor.json.encode, tui.scroll_into_view
  local queued, published, history_writes = {}, {}, {}
  local fold, ingress, next_payload
  next_payload = 0
  local function encode(frame)
    next_payload = next_payload + 1
    local key = 'wire-' .. next_payload
    payloads[key] = frame
    return key
  end
  nefor.json.encode = encode
  nefor.engine = {
    now = function() return 'now' end,
    check_frame = function() return true end,
    check_ncp_envelope = function() return true end,
    send = function(payload, target)
      published[#published + 1] = { envelope = nefor.json.decode(payload), target = target }
    end,
  }
  nefor.log = { error = error }
  nefor.bus = { on_fold = function(callback) fold = callback end, on_event = function() end }
  nefor.process = { connect_unix_lines = function(channel, receive)
    assert(channel == 'fixture-channel')
    ingress = receive
    return function(line)
      assert(line:sub(-1) == string.char(10))
      queued[#queued + 1] = line:sub(1, -2)
      return true
    end
  end }
  local engine_frontend = require('frontend.example_agent').new {
    channel = 'fixture-channel',
    tool_gate = 'fixture-gate', provider_peers = {}, expected_opening = opening.body,
    validate_import = error, shutdown = error,
    sessions = {
      producer_id = function() return opening.body.producer_id end,
      current_id = function() return opening.body.session_id end,
    },
  }
  assert(not ingress, 'construction must not connect the frontend')
  local prepare_error = engine_frontend.prepare_import(rows, opening, done)
  assert(not ingress, 'preparing the saved projection must not connect the frontend')
  engine_frontend.start()
  assert(prepare_error == nil, prepare_error)
  for _, row in ipairs(rows) do fold(row) end
  fold({ origin = 'step', payload = encode(opening) })
  ingress(encode({ input = chat.submitted { text = 'too early at engine' } }))
  assert(#published == 0 and #queued == 0, 'engine must not admit input before its opening commits')
  fold({ origin = 'step', payload = encode(done) })
  assert(#queued == #frames, 'connector must have accepted the prepared projection and completion')
  assert(nefor.json.decode(queued[#queued]).body.kind == sessions.resume_ended.kind)

  local slash = require('chat.slash')
  local history = require('libs.chat.history')
  local original_persist = history.persist
  history.persist = function(values) history_writes[#history_writes + 1] = values end
  tui.scroll_into_view = function() end
  local reduce = require('chat.private_switch').wrap(require('libs.chat.controller').build {
    handler_groups = { dispatch.group('stock input', {
      ['input.submit'] = require('chat.commands').build(slash, {}),
    }) },
  }, slash)
  local screen = { entries = {}, runs = {}, usage = {}, input_value = '', prompt_history = {} }
  local function receive(payload)
    local frame = nefor.json.decode(payload)
    local msg = { _event_source = frame.from }
    for key, value in pairs(frame.body) do msg[key] = value end
    local effects
    screen, effects = reduce(msg, screen)
    assert(#effects == 0, 'restore must not emit ordinary input')
  end
  for i = 1, #queued - 1 do receive(queued[i]) end
  assert(screen.resume_opening and #screen.entries == 0, 'partial history must not be visible')
  local before = screen
  local effects
  screen, effects = reduce({ kind = 'input.submit', value = 'too early at TUI' }, screen)
  assert(screen == before and #effects == 0 and #history_writes == 0 and #published == 0,
    'Enter before reducer adoption must not persist, echo optimistically, or submit')
  receive(queued[#queued])
  assert(not screen.resume_opening and screen.entries[1].text == 'real prompt'
    and screen.entries[2].text == 'real answer', 'selected transcript must commit before new input')
  screen, effects = reduce({ kind = 'input.submit', value = 'fresh after restore' }, screen)
  assert(#effects == 1 and effects[1].kind == 'send_to' and effects[1].target == 'engine')
  assert(#history_writes == 1 and history_writes[1][1] == 'fresh after restore')
  ingress(encode({ input = effects[1].body }))
  assert(#published == 1 and published[1].target == nil)
  local submitted = published[1].envelope
  assert(submitted.from == 'nefor-tui' and submitted.body.kind == chat.submitted.kind
    and submitted.body.text == 'fresh after restore' and submitted.body.submission_id ~= nil)

  -- The loop's refusal of a /compact reaches the private TUI live, settles
  -- the entry it names, and a saved copy is never forwarded.
  screen, effects = reduce({ kind = 'input.submit', value = '/compact' }, screen)
  local compact = effects[1].body
  assert(#effects == 1 and compact.kind == chat.compaction_requested.kind and compact.submission_id)
  local pending_entry = screen.entries[#screen.entries]
  assert(pending_entry.kind == 'compaction' and pending_entry.status == 'pending'
    and pending_entry.submission_id == compact.submission_id)
  local refusal = envelope('engine', chat.compaction_failed {
    submission_id = compact.submission_id, trigger = 'manual', message = 'nothing to compact' })
  local forwarded = #queued
  fold({ origin = 'step', target = 'nefor-tui', payload = encode(refusal), historical = true })
  fold({ origin = 'step', target = 'nefor-tui', payload = encode(envelope('mag', refusal.body)) })
  assert(#queued == forwarded, 'saved or foreign refusals are not forwarded')
  fold({ origin = 'step', target = 'nefor-tui', payload = encode(refusal) })
  assert(#queued == forwarded + 1)
  receive(queued[#queued])
  local settled = screen.entries[#screen.entries]
  assert(settled.kind == 'compaction' and settled.status == 'failed'
    and settled.display_summary == 'nothing to compact', 'the refusal settles the optimistic entry')
  history.persist, tui.scroll_into_view = original_persist, original_scroll
  nefor.json.encode, nefor.engine, nefor.bus, nefor.log, nefor.process = original_encode, nil, nil, nil, nil
end
print('cold_open: connector-queued restore gates Enter through TUI adoption and emits one fresh input')

-- A later live rewind relies on the TUI's canonical history having been seeded.
local body = record('lead', 'rewind_committed', { target_history_id = lead_messages()[1].history_id,
  expected_head = store:peek('lead').head })
apply(body, 'conversation-manager')
apply(protocol.projection_delta { conversation_id = 'lead', sequence = body.event.sequence,
  change = { kind = 'rewind_committed' } }, 'conversation-manager')
assert(#state.entries == 0 and state.input_value == 'real prompt')
-- Reject ordinary restore facts and notices at preparation, before a send
-- closure exists. The connector checks the exact encoded LF-terminated line.
local connector = require('frontend.connector')
done.body.replayed = #rows
local function prepare_with(kind, failure)
  local encoded, next_id = {}, 0
  local function encode(frame)
    if frame.body.kind == kind and failure == 'encoding' then error('fixture encoder rejection', 0) end
    next_id = next_id + 1
    local payload = tostring(next_id)
    encoded[payload .. '\n'] = frame.body.kind
    return payload
  end
  local function admit(line)
    local actual = assert(encoded[line])
    if actual == kind then return nil, {message = 'fixture admission rejection'} end
    return true
  end
  return cold_open.prepare(rows, opening, done, nil, function(frame)
    return connector.prepare(frame, encode, admit)
  end)
end
local fact_line = 5 -- header, saved start, run, saved completion, first fact
local notice_line
for i, row in ipairs(rows) do
  local row_body = payloads[row.payload].body
  if row_body.notice_id == 'saved-first' then notice_line = i + 1; break end
end
local no_send, failure = prepare_with(protocol.fact_recorded.kind, 'encoding')
assert(not no_send and failure:find('session line ' .. fact_line .. ': Cannot encode TUI frame: fixture encoder rejection', 1, true))
no_send, failure = prepare_with(restore.notice, 'admission')
assert(not no_send and failure:find('session line ' .. notice_line .. ': fixture admission rejection', 1, true))

-- Prepare real immutable strings and mutate the source tables before delivery.
local lines = {}
local send_prepared = assert(cold_open.prepare(rows, opening, done, nil, function(frame)
  return connector.prepare(frame, function(env)
    return env.body.kind .. ':' .. (env.body._restore or env.body).request_id
  end, function() return true end)
end))
opening.body.request_id, done.body.request_id = 'modified', 'modified'
assert(send_prepared(function(line) lines[#lines + 1] = line; return true end, error))
assert(lines[1] == sessions.session_start.kind .. ':request-fresh\n')
assert(lines[2] == protocol.fact_recorded.kind .. ':request-fresh\n')
assert(lines[#lines] == sessions.resume_ended.kind .. ':request-fresh\n')
opening.body.request_id, done.body.request_id = 'request-fresh', 'request-fresh'
local delivered = {}
local pipe_sent, pipe_failure, reported = send_prepared(function(line)
  if #delivered == 2 then return nil, 'closed pipe' end
  delivered[#delivered + 1] = line
  return true
end, function(frame)
  assert(frame.body.kind == restore.failed and frame.body._restore.request_id == 'request-fresh')
  return true
end)
assert(not pipe_sent and reported and pipe_failure == 'closed pipe')
print('cold_open: correlated atomic restore, notices, input gating, live rewind and pre-activation admission passed')

-- Compare display actions from resolved canonical images with the metadata
-- stream. A large image must not take any of its sibling's text allocation.
local display = require('libs.chat.conversation_projection')
local image_metadata = require('libs.conversation-manager.image-occurrences')
local id = 'image-fixture'
local begin_image = #rows + 1
record(id, 'created')
record(id, 'active_selected')
record(id, 'message_started', { message_id = 'assistant-image', role = 'assistant' })
for _, call in ipairs({'picture', 'sibling'}) do
  record(id, 'tool_exchange_started', { message_id = 'assistant-image', exchange_id = call, tool_call_id = call })
  record(id, 'tool_call_completed', { exchange_id = call, call = { id = call, name = 'test', arguments = {} } })
end
record(id, 'message_completed', { message_id = 'assistant-image' })
local image_fact
for _, call in ipairs({'picture', 'sibling'}) do
  record(id, 'message_started', { message_id = 'tool-' .. call, role = 'tool', tool_call_id = call })
  local result = call == 'picture' and { type = 'media', data = 'never sent', media_type = 'image/png' }
    or string.rep('s', 20000)
  local result_body = record(id, 'tool_result_recorded', { exchange_id = call, result = result,
    allocation = 'continuation', original_size = 100000 })
  if call == 'picture' then
    image_fact = result_body.event.event_id
    -- The durable envelope already holds metadata after producer admission.
    result_body.event = image_metadata.recorded_event(result_body.event)
  end
  record(id, 'message_completed', { message_id = 'tool-' .. call })
end
local image_rows = {}
for i = begin_image, #rows do image_rows[#image_rows + 1] = rows[i] end
local image_done = lifecycle(sessions.resume_ended, 'fresh')
image_done.body.replayed = #image_rows
local cold = display.new()
assert(assert(cold_open.prepare(image_rows, opening, image_done, nil, function(frame) return frame end))(function(frame)
  if frame.body.kind == protocol.fact_recorded.kind then
    local event = frame.body.event
    if event.event_id == image_fact then assert(event.result.data == nil and event.result.occurrence == nil) end
    display.fold_cold(cold, frame.body)
  end
  return true
end))
local resolved = display.reduce(display.new(), protocol.active_changed { conversation_id = id })
local _, expected = display.reduce(resolved, protocol.snapshot { conversation_id = id, found = true,
  projection = projection.transcript(store:peek(id)) })
local function output(actions, wanted_id)
  for _, action in ipairs(actions) do
    if action.kind == 'tool_completed' and action.exchange_id == wanted_id then return action.output end
  end
end
local actual = display.present_cold(cold)
assert(output(actual, 'picture') == '[Image result: image/png]')
assert(type(output(expected, 'sibling')) == 'string')
assert(output(actual, 'sibling') == output(expected, 'sibling'))
print('cold_open: resolved and metadata-only continuation images render alike without reading image data')

-- A reopened engine cannot finish a compaction its predecessor started: a
-- restored pending entry without a terminal fact is not shown as in progress.
do
  local controller = require('libs.chat.controller')
  local Entry = require('libs.chat.entry')
  local stale = Entry.compaction({ request_id = 'stale', status = 'pending', trigger = 'manual' })
  local done_entry = Entry.compaction({ request_id = 'done', status = 'complete' })
  local staged = { entries = { done_entry, stale }, conversation_projection = display.new() }
  local shown = controller.present_cold_transcript({ entries = {} }, staged)
  assert(shown.entries[1] == done_entry and shown.entries[2].status == 'interrupted'
    and shown.entries[2].request_id == 'stale')
  shown = controller.present_cold_conversation({ entries = { stale } }, display.new())
  assert(shown.entries[1].status == 'interrupted')
end
print('cold_open: restored pending compaction without a terminal is shown as interrupted')
