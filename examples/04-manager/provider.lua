-- The client translates messages and tools to the service's protocol.
-- Both services stream one event per tool call, then a completed answer.
local bin = assert(nefor.engine.executable()):match("^(.*)/")
local tool = {
  name = "mag",
  description = "Run a complete MAG workflow and get its result. Make one call per answer.",
  parameters = { type = "object", properties = { program = { type = "string" } },
    required = { "program" }, additionalProperties = false },
}

local guide = [[
At the Last Laugh, use mag for work. Supply one complete MAG program.
To repair the doorman's password rule:
import nefor.workflow.{compile_graph}
import `03-workshop`.main as workshop
compile_graph(workshop.workflow)

To ask another agent about the guest book:
import nefor.workflow.{>>>, compile_graph}
import club.{diary}
import manager.{agent}
compile_graph(diary >>> agent("reader", "What changed? Give a short conclusion."))

The diary is a sample. Use only these primitives. When you can answer, reply in words.]]

return function(plugins, provider, model)
  assert(provider == "openai" or provider == "chatgpt", "Choose mock, openai or chatgpt")
  local folder = plugins .. "/" .. provider .. "/lua/"
  package.path = folder .. "?/init.lua;" .. package.path
  local options = { model = model, program = bin .. "/" .. provider .. "-provider" }
  if provider == "openai" then
    options.base_url = assert(os.getenv("OPENAI_BASE_URL"), "Set OPENAI_BASE_URL")
    options.key = os.getenv("OPENAI_API_KEY")
  end
  local client = require(provider).start(options)
  return function(messages, done, _, system)
    local history = { { role = "system", content = system .. "\n" .. guide } }
    for _, message in ipairs(messages) do table.insert(history, message) end
    local calls = {}
    client:stream({ messages = history, tools = { tool } }, function(event)
      local kind = event.kind
      if kind == "retry" then calls = {}
      elseif kind == "tool_call" then
        table.insert(calls, { id = event.id, name = event.name, arguments = event.arguments })
      elseif kind == "completed" then
        done { role = "assistant", content = event.text or "", tool_calls = calls,
          provider_context = event.provider_context }
      elseif kind == "failed" or kind == "lost" or kind == "cancelled" or kind == "error" then
        done(nil, event.message or kind)
      end
    end)
  end
end
