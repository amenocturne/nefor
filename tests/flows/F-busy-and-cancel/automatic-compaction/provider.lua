-- The first answer says that the context is almost full, so the next prompt compacts the
-- conversation first. That compaction doesn't end by itself. The one after it does.
local mock = require("libs.mock-provider")
local FRESH = "Human input after cancelling automatic compaction"
local compactions = 0

return {
  model = "gpt-test", models = { "gpt-test" }, context_windows = { ["gpt-test"] = 100 },

  compact = function()
    compactions = compactions + 1
    if compactions == 1 then mock.sleep(600000) end
    return mock.checkpoint("the second compaction")
  end,

  respond = function(request)
    local last = request.messages[#request.messages]
    if last.content == "Seed measured occupancy" then return mock.text("seed answer", { tokens = 95 }) end
    local shortened = request.shortened
    if last.content == FRESH and shortened and shortened.checkpoint.artifact == "the second compaction" then
      return mock.text("Fresh answer after hard-compaction cancellation")
    end
    return mock.error("Expected the new prompt behind the second compaction: " .. nefor.json.encode(request))
  end,
}
