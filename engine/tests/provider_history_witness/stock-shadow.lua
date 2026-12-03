-- Runs only from an isolated copied starter. Preserve its real provider path;
-- produce a second native request body on paper, without ever delivering it.
local equal = require('libs.conversation-manager').domain.equal
local copy = require('nefor.json_copy').copy
return function(original, root, import_opening, is_resume)
  local history = dofile(root .. '/provider-ordered-history.lua')
  local function spawn_spec(name, command, opts)
    local local_history = history.new { import_opening = import_opening }
    local make = opts.translator
    opts.translator = function(...)
      local translator = make(...)
      local complete = translator.complete
      translator.complete = function(request, stock_context)
        local candidate_request = copy(request)
        local actual = complete(request, stock_context)
        local local_context, fault = local_history:context(candidate_request.conversation_id)
        local candidate = local_context and complete(candidate_request, local_context)
        local row = { request_id = request.request_id, provider = name,
          phase = not is_resume and 'fresh' or import_opening and 'cold' or 'framed',
          stock_watermark = stock_context.watermark, local_watermark = local_context and local_context.watermark,
          matches = candidate ~= nil and equal(actual, candidate), fault = fault }
        if not row.matches then row.stock = actual; row.candidate = candidate end
        local f = assert(io.open(root .. '/provider-shadow-wire.jsonl', 'a'))
        assert(f:write(nefor.json.encode(row), '\n')); assert(f:close())
        return actual
      end
      return translator
    end
    local spec, err = original.spawn_spec(name, command, opts)
    if spec then spec.fold_before_egress = local_history.observe end
    return spec, err
  end
  return { spawn_spec = spawn_spec }
end
