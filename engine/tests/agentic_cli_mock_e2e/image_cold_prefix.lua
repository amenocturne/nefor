local dispatch_starter = dispatch
local hwm = 0
function dispatch(log)
  local tail = #log
  dispatch_starter(log)
  for i = hwm + 1, tail do
    local row = log[i]
    local ev = require('core.event').decode(row)
    if not row.historical and ev and ev.kind == 'mag.run_result' and ev.body.image_references then
      local fh = assert(io.open(nefor.engine.cwd() .. '/image-cold-prefix.jsonl', 'w'))
      for j = 1, i do assert(fh:write(nefor.json.encode(log[j]), '\n')) end
      assert(fh:close())
    end
  end
  hwm = tail
end
