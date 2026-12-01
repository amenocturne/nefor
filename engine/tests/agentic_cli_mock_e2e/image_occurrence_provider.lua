local mock = require("libs.mock-provider")
local function record(kind, messages)
  local file = assert(io.open("image-provider.jsonl", "a"))
  assert(file:write(nefor.json.encode { phase = kind, messages = messages }, "\n"))
  assert(file:close())
end

mock.serve {
  respond = function(request)
    local last = request.messages[#request.messages]
    local content = last and last.content or ""
    if type(content) == "string" and content:find("fresh image witness", 1, true) then
      record("resume", request.messages)
      return mock.text("resumed image")
    elseif last and last.role == "tool" then
      record("live", request.messages)
      return mock.text("read image")
    end
    record("initial", request.messages)
    return mock.tool_call("read_image", { path = "witness.png" })
  end,
}
