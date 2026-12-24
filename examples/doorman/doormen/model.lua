-- This doorman is a model. Be nice to it.
--
-- The other two were a few lines, so we wrote them. Talking to a model is a lot more:
-- answers that come in pieces, retries, keys. Somebody has done it, so we take theirs.

require("plugins") -- gets it, if it isn't here yet
local openai = require("openai")

local model = openai.start {
  base_url = "http://localhost:11434/v1", -- Ollama; any service that speaks OpenAI's protocol will do
  model = "gemma3",
}

local instruction = [[
You are a doorman. You like polite people and good stories, and you can't stand lies.
Answer with one line. Begin it with "yes" to let the person in, or with "no".
]]

return function(said, decide)
  model:ask({ system = instruction, text = said }, function(answer, err)
    if err then
      decide(false, "The doorman has fallen asleep: " .. err)
      return
    end
    decide(answer:lower():match("^yes") ~= nil, answer)
  end)
end
