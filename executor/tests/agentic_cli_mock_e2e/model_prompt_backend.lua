local mock = require("libs.mock-provider")
local scenario = "__CASE__"
local program = [=[
__PROGRAM__
]=]
local FOREVER = 1000000000
local held = false
local receipts = {}

-- A piece holds just "partial", the first one of the answer that is interrupted.
return { chunk_codepoints = #"partial", respond = function(request)
  if request.model == "prompt-probe" then
    if scenario == "interrupt" and not held then
      held = true
      return mock.text("partial answer", { hold = function() mock.sleep(FOREVER) end })
    end
    return mock.text("answer")
  end

  local last = request.messages[#request.messages]
  if last.name == "mag-apply" then
    receipts[#receipts + 1] = last.content
  elseif last.role ~= "user" or #receipts ~= 0 then
    return mock.error("expected mag-apply receipt")
  end
  if #receipts == 0 or (scenario == "interrupt" and #receipts == 1) then
    return mock.tool_calls { { id = "apply-" .. #receipts, name = "mag-apply",
      arguments = { file = "probe" .. #receipts .. ".mag", content = program } } }
  end
  return mock.text(nefor.json.encode(receipts))
end }
