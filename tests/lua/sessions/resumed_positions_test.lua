local root, scratch = assert(arg[1]), assert(arg[2])
package.path = root .. '/lua/?.lua;' .. root .. '/lua/?/init.lua;' .. package.path

local payloads = { null = {} }
local function encode(value)
  payloads[#payloads + 1] = value
  return tostring(#payloads)
end
local function decode(line) return assert(payloads[tonumber(line) or line], line) end

local log, batches, predicate = {}, 0, nil
local function publish(rows)
  batches = batches + 1
  for _, row in ipairs(rows) do
    for key in pairs(row) do
      assert(key == 'ts' or key == 'origin' or key == 'target' or key == 'payload')
    end
    assert(row.target == nil or type(row.target) == 'string')
    log[#log + 1] = row
  end
  return #log
end
local function read(position, attached_through)
  local row = {}
  for key, value in pairs(log[position]) do row[key] = value end
  row.historical = predicate ~= nil and predicate(position)
  return row, position <= attached_through
end
nefor = {
  json = { encode = encode, decode = decode },
  engine = {
    now = function() return 'boot' end,
    check_log_entry = function(row)
      assert(type(row.ts) == 'string' and type(row.origin) == 'string' and type(row.payload) == 'string')
    end,
    publish = publish,
    send = function(payload) publish {{ ts = 'boot', origin = 'step', payload = payload }} end,
  },
  fs = {
    open_verified_append = function(path, expected_lines)
      local file <close> = assert(io.open(path))
      assert(file:read('*a') == table.concat(expected_lines))
      return assert(io.open(path, 'a'))
    end,
  },
  bus = { set_resumed_predicate = function(fn) predicate = fn end },
}
local Sessions = require('libs.sessions')
local function journal(id, rows)
  local path = scratch .. '/' .. id .. '.jsonl'
  local file <close> = assert(io.open(path, 'w'))
  local prefix = encode { _session = true, session_id = id } .. '\n'
  for _, row in ipairs(rows) do prefix = prefix .. encode(row) .. '\n' end
  assert(file:write(prefix))
  return path, prefix
end
local protocol = require('nefor.session_protocol')
local first = { ts = 'saved-1', origin = 'step', target = payloads.null, payload = 'opaque' }
local second = { ts = 'saved-2', origin = 'step', target = 'peer', payload = 'targeted', historical = false }
local path, prefix = journal('saved', { first, second })
local sessions = assert(Sessions.new { root = scratch })
local activate
local id, saved_count = sessions.init_import('saved', 'request', 'resume', function(rows)
  assert(#rows == 2 and rows[1].payload == first.payload and rows[2].payload == second.payload)
  assert(#log == 0)
end, nil, function(release) activate = release end)
assert(id == 'saved' and saved_count == 2 and batches == 1 and #log == 2)
assert(log[1].ts == first.ts and log[1].origin == first.origin and log[1].target == nil)
assert(log[2].ts == second.ts and log[2].target == second.target)
assert(not sessions.current_id() and not read(1, 0).historical)
nefor.bus.set_resumed_predicate(function(position) return position <= saved_count end)

publish {{ ts = 'boot', origin = 'git-worktree', payload = encode { from = 'git-worktree', type = 'event', body = { kind = 'git-worktree.hello' } } }}
local early, before_early = read(1, 0)
local late, before_late = read(1, 3)
local live, before_live = read(3, 3)
assert(early.historical and not before_early and late.historical and before_late)
assert(not live.historical and before_live)
for i = 1, 3 do sessions.receive_msg(read(i, 0)) end
assert(not sessions.current_id() and #log == 3)
activate()
assert(sessions.current_id() == id and #log == 5)
assert(decode(log[4].payload).body.kind == protocol.session_start.kind)
local done = decode(log[5].payload).body
assert(done.kind == protocol.resume_ended.kind and done.replayed == saved_count and done.resume_id == 'resume')
assert(not read(4, 3).historical and not read(5, 3).historical)
local file <close> = assert(io.open(path))
local stored = file:read('*a')
assert(stored:sub(1, #prefix) == prefix)
local appended = assert(stored:sub(#prefix + 1):match('^(%d+)\n$'))
assert(decode(appended).payload == live.payload, 'the writer must not append the saved rows again')

log, batches, predicate = {}, 0, nil
journal('invalid', { first, { origin = 'step' } })
local invalid = assert(Sessions.new { root = scratch })
local reject
assert(not invalid.init_import('invalid', 'request', 'resume', function() error('must validate each row first') end,
  nil, function(failure) reject = failure end))
assert(batches == 0 and not invalid.current_id())
reject()
assert(decode(log[1].payload).body.kind == protocol.transition_failed.kind)
assert(not read(1, 0).historical)
print('sessions: one saved batch, independent attachment, delayed activation and invalid-row rejection passed')
