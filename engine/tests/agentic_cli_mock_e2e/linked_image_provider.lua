local mock = require('libs.mock-provider')
local call_count = 0
mock.serve { respond = function(request)
  call_count = call_count + 1
  local last = request.messages[#request.messages]
  local fresh = last.role == 'user' and last.content == 'fresh after linked image import'
  local phase = fresh and 'fresh' or (last.role == 'tool' and 'settled' or 'initial')
  local f = assert(io.open('linked-provider.jsonl', 'a'))
  assert(f:write(nefor.json.encode { phase = phase, ordinal = call_count,
    feedback_call_id = last.tool_call_id }, '\n'))
  assert(f:close())
  if fresh then return mock.text('fresh import turn finished') end
  if last.role == 'tool' then return mock.text('linked image finished') end
  -- B continues A's conversation, so its provider call ID must be fresh.
  -- The graph's read_image call stays identical to exercise local ID reuse.
  local call_id = last.content == 'run linked image again'
    and 'launch_linked_image_again' or 'launch_linked_image'
  return mock.tool_calls {{ id = call_id, name = 'mag-apply', arguments = {
    file = 'linked.mag', content = [=[
import nefor.{>>>, ToolApprovalPolicy, ToolCalls, Toolset, compile_graph, source, tool_call, tools}
let readers = Toolset {policy: ToolApprovalPolicy.ReadOnly, tools: ["read_image"]}
let batch = ToolCalls {calls: [tool_call("linked-image-call", "read_image", read_json("linked.json"))]}
compile_graph(source("request", batch) >>> tools("read", readers))
]=],
  } }}
end }
