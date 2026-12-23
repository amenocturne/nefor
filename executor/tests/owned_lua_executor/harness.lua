-- Prelude the Rust harness puts in front of a fixture (after `fixture_path`).
-- The fixture reports through files in the case directory and selects the
-- engine exit: an error in init or in a top-level hook becomes exit 1.
local dir = assert(os.getenv('OWNED_FIXTURE_DIR'))
local exiting = false
local rows, finish_on = {}, nil

local function write(name, text)
    local file = assert(io.open(dir .. '/' .. name, 'w'))
    assert(file:write(text))
    assert(file:close())
end

function fixture_fail(err)
    if exiting then return end
    exiting = true
    write('failure', tostring(err))
    nefor.engine.exit(1)
end

-- Save the rows of the bus seen so far, then exit 0.
function fixture_finish()
    if exiting then return end
    exiting = true
    if nefor.json.mark_array then nefor.json.mark_array(rows) end
    write('rows.json', nefor.json.encode(rows))
    nefor.engine.exit(0)
end

-- Finish once the row with this payload has been folded.
-- selene: allow(unused_variable)
function fixture_finish_on(payload) finish_on = payload end

-- Registered first, so it has folded a row before any fixture subscriber runs.
nefor.bus.on_fold(function(row)
    rows[#rows + 1] = { payload = row.payload, origin = row.origin, target = row.target }
    if finish_on ~= nil and row.payload == finish_on then fixture_finish() end
end)

local function guard(name, hook)
    if type(hook) ~= 'function' then return hook end
    return function(...)
        local ok, err = pcall(hook, ...)
        if not ok then fixture_fail(name .. ': ' .. tostring(err)) end
    end
end

-- Subscriber failures normally only log; fixture assertions must fail the case.
function _G.fixture_subscribe(handler)
    nefor.bus.on_fold(guard('fixture subscriber', handler), true)
end

local spawn = nefor.spawn
nefor.spawn = function(options)
    for _, key in ipairs { 'on_stdout', 'on_stderr', 'on_exit' } do
        options[key] = guard(key, options[key])
    end
    return spawn(options)
end

local ok, err = pcall(dofile, fixture_path)
if not ok then
    fixture_fail('init: ' .. tostring(err))
    return
end
