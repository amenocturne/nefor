-- Stage a saved journal for replay without opening its writer until startup is ready.
local M = {}

local function prepare(opts)
  local journal = opts.sessions
  if not opts.saved_id then
    return { open = function()
      if opts.prepare_screen then return journal.init_import(nil, opts.request_id, nil, opts.validate, opts.prepare_screen) end
      return journal.init(nil, opts.request_id)
    end }
  end

  local release, discard
  local id, count, before = journal.init_import(opts.saved_id, opts.request_id, opts.resume_id,
    opts.validate, opts.prepare_screen, function(activate, abort) release, discard = activate, abort end)
  if count then
    nefor.bus.set_resumed_predicate(function(position)
      return position > before and position <= before + count
    end)
  end
  return { open = function()
    if release then release() end
    return id
  end, discard = discard }
end

function M.stage(opts)
  local journal = prepare(opts)
  local function open_when_ready(instructions, on_open)
    local function open()
      if not opts.stopping() then on_open(journal.open()) end
    end
    if instructions then instructions.then_activate(open, journal.discard) else open() end
  end
  return { open_when_ready = open_when_ready }
end

return M
