-- This doorman is a model. Be nice to it.
--
-- The other two were a few lines, so we wrote them. Talking to a model is a lot more:
-- answers that come in pieces, retries, keys. Somebody has done it, so we take theirs.

require("plugins") -- gets it, if it isn't here yet
local openai = require("openai")

-- Git brings the Lua. The program comes with nefor, beside the engine.
local programs = assert(nefor.engine.executable()):match("^(.*)/")
local provider = programs .. "/openai-provider"
assert(nefor.fs.is_executable(provider), "There is no program " .. provider)

local model = openai.start {
  program = provider,
  base_url = "http://localhost:11434/v1", -- Ollama; any service that speaks OpenAI's protocol will do
  model = nefor.runtime.argv[2] or "gemma3",
}

local instruction = [[
You're the doorman at the Last Laugh. Manners are the price of admission.
Start with "no" for insults, rude demands or lies. Start with "yes" for polite guests.
Give your verdict and a witty reason in one short line.
]]

local function take_the_post()
  local conversation = {} -- a model remembers nothing by itself, so it gets all of it each time

  local function remember(role, text)
    table.insert(conversation, { role = role, content = text })
  end

  return function(said, decide)
    remember("user", said)
    model:ask({ system = instruction, messages = conversation }, function(answer, err)
      if err then
        decide(false, "The doorman has fallen asleep: " .. err)
        return
      end
      remember("assistant", answer)
      decide(answer:lower():match("^yes") ~= nil, answer)
    end)
  end
end

return take_the_post()
