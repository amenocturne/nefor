local root, scratch = assert(arg[1]), assert(arg[2])
package.path = root .. '/lua/?.lua;' .. root .. '/lua/?/init.lua;' .. package.path

local payloads = { null = {} }
local function encode(value)
  payloads[#payloads + 1] = value
  return tostring(#payloads)
end
local function decode(line) return assert(payloads[tonumber(line) or line], line) end

local log = {}
nefor = {
  json = { encode = encode, decode = decode },
  engine = {
    now = function() return 'boot' end,
    check_log_entry = function(row)
      if type(row.ts) ~= 'string' or type(row.origin) ~= 'string' or type(row.payload) ~= 'string' then
        return nil, { code = 'invalid_log_entry', message = 'missing row field' }
      end
      return true
    end,
    send = function(payload)
      log[#log + 1] = { ts = 'boot', origin = 'step', payload = payload }
    end,
  },
  fs = {
    open_verified_append = function(path, expected_lines)
      local file <close> = assert(io.open(path))
      assert(file:read('*a') == table.concat(expected_lines))
      return assert(io.open(path, 'a'))
    end,
  },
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
local second = { ts = 'saved-2', origin = 'step', target = 'peer', payload = 'targeted' }
journal('saved', { first, second })
local sessions = assert(Sessions.new { root = scratch })
local function validate(rows)
  assert(#rows == 2 and rows[1].payload == first.payload and rows[2].payload == second.payload)
end
local saved = assert(sessions.open_saved('saved', validate))
assert(saved.rows[1].ts == first.ts and saved.rows[1].target == nil)
assert(saved.rows[2].ts == second.ts and saved.rows[2].target == second.target)
assert(not sessions.current_id())
assert(saved.activate('saved-request') == 'saved')
assert(sessions.current_id() == 'saved')
assert(decode(log[1].payload).body.kind == protocol.session_start.kind)

journal('invalid', { first, { payload = 'incomplete' } })
local invalid = assert(Sessions.new { root = scratch })
local refused, reason = invalid.open_saved('invalid', validate)
assert(not refused and reason:find('missing row field', 1, true))
assert(not invalid.current_id())
assert(decode(log[1].payload).body.request_id == 'saved-request')
invalid.refuse('invalid', 'failed-request', reason)
local failure = decode(log[2].payload).body
assert(failure.kind == protocol.transition_failed.kind and failure.request_id == 'failed-request')
assert(failure.session_id == 'invalid' and failure.message == reason)

nefor.fs.exists = function() return false end
nefor.fs.mkdir_p = function() return true end
local fresh = assert(Sessions.new { root = scratch })
local id = assert(fresh.init('new-request'))
local started = decode(log[3].payload).body
assert(started.kind == protocol.session_start.kind and started.session_id == id)
assert(started.request_id == 'new-request')
