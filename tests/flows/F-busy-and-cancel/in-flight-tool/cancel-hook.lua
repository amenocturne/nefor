return function(basic)
  local emit = require('core.envelope').emit_as
  local calls, old_reply, old_turn = {}, nil, nil
  local function note(label)
    local f = assert(io.open('tool-native-order.txt', 'a')); assert(f:write(label, '\n')); assert(f:close())
  end
  nefor.bus.on_event('conversation.fact.recorded', function(entry)
    local event = nefor.json.decode(entry.payload).body.event
    if not old_turn and event.kind == 'turn_started' and event.actor_id == 'lead-model' then old_turn = event.turn_id end
  end)
  basic.watch_write = function(payload, child)
      local line = nefor.json.decode(payload)
      if line.operation == 'read_file' then
        local path = line.args.path
        if path == 'old-read.txt' or path == 'new-read.txt' then
          calls[line.id] = path
          note('dispatched:' .. path)
        end
      end
    return child:write(payload)
  end
  local on_stdout = basic.on_stdout
  basic.on_stdout = function(line)
      local b = nefor.json.decode(line)
      if b.output ~= nil and calls[b.id] == 'old-read.txt' then
        assert(not old_reply and nefor.json.encode(b.output):find('OLD_NATIVE_RESULT', 1, true))
        old_reply = line
        note('withheld:old-read.txt')
        emit('nefor-tui', nil, { kind = 'chat.interrupt', turn_id = assert(old_turn), drop_queued = true })
      elseif b.output ~= nil and calls[b.id] == 'new-read.txt' then
        assert(old_reply and nefor.json.encode(b.output):find('NEW_NATIVE_RESULT', 1, true))
        note('released:old-before-new')
        on_stdout(old_reply)
        on_stdout(line)
        old_reply = nil
      else
        on_stdout(line)
      end
  end
end
