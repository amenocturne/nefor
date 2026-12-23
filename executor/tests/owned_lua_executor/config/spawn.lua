assert(not pcall(nefor.spawn, { command = {} }))
---@diagnostic disable-next-line: assign-type-mismatch
assert(not pcall(nefor.spawn, { command = { 'sh', false } }))
---@diagnostic disable-next-line: assign-type-mismatch
assert(not pcall(nefor.spawn, { command = { 'sh' }, on_exit = 42 }))
local missing, why = nefor.spawn { command = { '/no/such/nefor-test-program' } }
assert(missing == nil and type(why) == 'string' and #why > 0)

local left = 3
local function finished()
  left = left - 1
  if left == 0 then nefor.engine.exit(23) end
end

local out, errors = {}, {}
local first = assert(nefor.spawn {
  command = { 'sh', '-c', [[
    cat
    printf 'bad\nlast\n'
    awk 'BEGIN {for (i=1;i<=1024;i++) printf "%0128d\n", i}' >&2
    printf '\ntail' >&2
    exit 7
  ]] },
  on_stdout = function(line)
    if line == 'bad' then error('intentional stdout error') end
    table.insert(out, line)
  end,
  on_stderr = function(line)
    table.insert(errors, line)
    if line == '' then error('intentional stderr error') end
  end,
  on_exit = function(code)
    assert(code == 7 and table.concat(out, '|') == 'one||last')
    assert(#errors == 1026 and errors[1025] == '' and errors[1026] == 'tail')
    for i = 1, 1024 do assert(tonumber(errors[i]) == i) end
    finished()
  end,
})

local echoed
local second = assert(nefor.spawn {
  command = { 'sh', '-c', [[cat; printf 'raw stderr\n\nend!' >&2]] },
  on_stdout = function(line) echoed = line end,
  on_exit = function(code)
    assert(code == 0 and echoed == 'two')
    finished()
  end,
})
local sleeper = assert(nefor.spawn {
  command = { 'sh', '-c', 'exec sleep 30' },
  on_exit = function(code)
    assert(code == 137)
    finished()
  end,
})
assert(sleeper:close())
assert(sleeper:kill())
local ok, err = first:write('bad\nframe')
assert(not ok and err.code == 'invalid_framing' and err.message)
assert(first:write('one'))
assert(second:write('two'))
assert(second:close())
assert(first:write(''))
assert(first:close())
local accepted, reason = first:write('late')
assert(not accepted and reason.code == 'unavailable' and reason.message)
