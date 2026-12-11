-- Stage a saved journal for replay without opening its writer until startup is ready.
local M = {}

function M.stage(opts)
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

return M
