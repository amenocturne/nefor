-- Hold exactly one real native delivery. The action and MAG run have already
-- accepted it. Let the other image settle before reopening the same session.
local deliver, dispatch_example = nefor.engine.deliver, dispatch
local held, settled_first, resumed, released, session_id
local hwm = 0
local witness = 'image-live-reopen'
local send = nefor.engine.send
-- Session teardown cancels example-agent-owned workflows. Reuse the compiled
-- program, not the child submission: only the fixture owns this root and
-- its execute correlation. Leave the real teardown and replay in place.
function nefor.engine.send(payload, target)
  if target == 'mag' then
    local ev = require('core.event').decode { payload = payload }
    if ev and ev.kind == 'mag.execute' and ev.decoded.from == 'lead-workflow'
        and ev.body.invocation_label == 'witness.mag' then
      payload = nefor.json.encode {
        type = 'event', from = 'image-fixture', ts = nefor.engine.now(),
        body = require('nefor.graph_protocol').execute {
          id = witness, run_id = witness,
          session_id = ev.body.session_id, artifact = ev.body.artifact,
        },
      }
    end
  end
  return send(payload, target)
end
local file = nefor.engine.cwd() .. '/image-live-prefix.jsonl'
local prefix = nefor.engine.cwd() .. '/image-before-reopen.jsonl'
function nefor.engine.deliver(peer, payload)
  if peer == 'basic-tools' then
    local ev = require('core.json_decode').owned(payload)
    local body = ev.body
    if body and body.capability == 'read_image' and body.args.path:match('/other/witness%.png$') then
      assert(not held, 'repeated native image delivery')
      held = payload
      return
    end
  end
  return deliver(peer, payload)
end

local function save_prefix(log, last)
  local fh = assert(io.open(file, 'w'))
  for i = 1, last do assert(fh:write(nefor.json.encode(log[i]), '\n')) end
  assert(fh:close())
end

function dispatch(log)
  local tail = #log
  dispatch_example(log)
  for i = hwm + 1, tail do
    local ev = require('core.event').decode(log[i])
    if ev then
      local body = ev.body
      if ev.kind == 'sessions.session_start' and not body.from_resume then
        session_id = body.session_id
      elseif ev.kind == 'action.result' and body.image_occurrence and not resumed then
        settled_first = true
      elseif ev.kind == 'sessions.replay.end' and resumed and not released then
        -- A fresh row between chunks must not inherit reconstruction provenance.
        require('core.envelope').emit_as('image-fixture', nil, { kind = 'fixture.between_chunks' })
        released = 'waiting'
      elseif ev.kind == 'sessions.resume_done' and body.request_id == witness then
        assert(released == 'waiting')
        released = true
        deliver('basic-tools', held)
      elseif ev.decoded.from == 'mag' and body.in_reply_to == witness
          and (ev.kind == 'mag.error' or ev.kind == 'mag.run_result') then
        local ok = ev.kind == 'mag.run_result' and body.status == 'completed' and released == true
        save_prefix(log, i)
        if not ok then io.stderr:write('image fixture: ', nefor.json.encode(body), '\n') end
        nefor.engine.defer(function() nefor.engine.shutdown {
          code = ok and 0 or 1, reason = 'image fixture settled', grace_ms = 2000,
        } end)
      end
    end
  end
  hwm = tail
  if held and settled_first and not resumed then
    resumed = true
    local fh = assert(io.open(sessions_root .. '/' .. session_id .. '.jsonl', 'r'))
    local contents = fh:read('*a')
    fh:close()
    fh = assert(io.open(prefix, 'w'))
    assert(fh:write(contents))
    assert(fh:close())
    require('core.envelope').emit_as('image-fixture', nil, session_protocol.resume_requested {
      session_id = session_id, request_id = witness,
    })
  end
end
