local mock = require('libs.mock-provider')
local marker = os.getenv('NEFOR_FLOW_WORKSPACE') .. '/old-lead.json'
local lead, session_id
nefor.bus.on_event('mag.run_started', function(entry)
  local body = nefor.json.decode(entry.payload).body
  if body.principal == 'lead' then lead, session_id = body.run_id, body.session_id end
end)

local function retired_lead()
  local file = assert(io.open(marker, 'r'))
  local run = nefor.json.decode(file:read('*a'))
  file:close()
  if not lead or lead == run.id then return false end
  local journal = assert(io.open(os.getenv('NEFOR_SESSIONS_DIR') .. '/' .. run.session .. '.jsonl', 'r'))
  local ended = false
  for line in journal:lines() do
    local row = nefor.json.decode(line)
    local event = row.payload and nefor.json.decode(row.payload)
    if event and event.from == 'mag' and event.body.kind == 'mag.run_result'
        and event.body.run_id == run.id and event.body.status == 'killed' then ended = true end
  end
  journal:close()
  return ended
end

return {respond = function(request)
  local messages = request.messages
  local prompt = messages[#messages].content
  if prompt == 'Open first host' then
    local file = assert(io.open(marker, 'w'))
    assert(file:write(nefor.json.encode { id = assert(lead), session = assert(session_id) }))
    assert(file:close())
    return mock.text('First opening answered')
  end
  if prompt == 'Check second opening' and retired_lead() then
    for _, m in ipairs(messages) do
      if m.content == 'Open first host' then return mock.error('previous opening leaked') end
    end
    return mock.text('Old host ended before fresh conversation')
  end
  return mock.error('Expected new host after old host termination')
end}
