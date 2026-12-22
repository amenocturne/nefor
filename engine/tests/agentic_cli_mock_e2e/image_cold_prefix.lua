local log = {}
nefor.bus.on_fold(function(row)
  log[#log + 1] = row
  local ev = require('core.event').decode(row)
  if not row.historical and ev and ev.kind == 'mag.run_result' and ev.body.image_references then
    local fh = assert(io.open(nefor.engine.cwd() .. '/image-cold-prefix.jsonl', 'w'))
    for j = 1, #log do assert(fh:write(nefor.json.encode(log[j]), '\n')) end
    assert(fh:close())
  end
end)
