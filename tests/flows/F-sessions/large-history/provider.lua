local mock = require("libs.mock-provider")
local size = 1536 * 1024
mock.serve {
  chunk_codepoints = size,
  respond = function(request)
    local last = request.messages[#request.messages]
    local part = last.content:match("^Save page ([1-3])$")
    if part then return mock.text(part:rep(size)) end
    if last.content == "Check the saved pages" then
      local pages = {}
      for _, message in ipairs(request.messages) do
        if message.role == "assistant" and #message.content == size then
          pages[#pages + 1] = message.content:sub(1, 1)
        end
      end
      if table.concat(pages) == "123" then return mock.text("All three pages restored in order.") end
    end
    return mock.error("Unexpected prompt or missing saved pages")
  end,
}
