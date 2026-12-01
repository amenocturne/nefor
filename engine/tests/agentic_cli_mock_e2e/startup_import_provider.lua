local mock = require("libs.mock-provider")
local calls = 0

mock.serve {
  respond = function(request)
    local last = request.messages[#request.messages]
    local prompt = last and nefor.json.encode(last.content) or ""
    if prompt:find("seed import witness", 1, true) then
      return mock.text("seed assistant answer")
    end
    calls = calls + 1
    local input = nefor.json.encode(request.messages)
    local file = assert(io.open("import-provider.jsonl", "a"))
    assert(file:write(input, "\n"))
    assert(file:close())
    if calls == 1 and input:find("fresh import witness", 1, true)
        and input:find("seed import witness", 1, true)
        and input:find("seed assistant answer", 1, true) then
      return mock.text("restored context reached the provider")
    end
    return mock.error("unexpected request or missing restored context")
  end,
}
