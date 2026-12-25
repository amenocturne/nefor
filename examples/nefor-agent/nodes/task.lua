-- The `task` node: what an agent is given, as a prompt for its model.
--
--   Prompt ─┐            text that is ready for a model
--   Task ───┴─> task ──> Out
--
-- A task that is text is the prompt. Any other value is written as JSON, together with its
-- type. When the agent's answer has a type, the prompt also says into which file the answer
-- goes, and check.lua reads it there.
local answer_file = require("nodes.answer_file")

local ANSWER = [[


---

Your answer is a value of a type. Write it as JSON to this file, with `write_file`:

    %s

You can write the file whole or replace a place in it, as often as you need. When you finish, the file is checked. If something is wrong with it, you are told what, and you correct the file. What you say when you finish is not read.

The value has to follow this JSON Schema:

```json
%s
```]]

local function text_of(node, value, schema)
  value = node.services.tool_outputs.of_task(node.run_id, value)
  if schema and type(value) ~= "string" then value = { value = value, mag_type = schema } end
  return node.services.model_context.project({ { value = value } })[1]
end

-- Without a type of the answer the prompt is ready. Otherwise MAG is asked how the type is
-- written as JSON Schema.
local function prompt(node, text)
  if node.config.answer.constructor == "None" then return { Out = text } end
  local path, problem = answer_file.path(node)
  if not path then return { fail = problem } end
  -- An agent in a loop has another answer each time.
  os.remove(path)
  node.state.asked = (node.state.asked or 0) + 1
  node.state.question = node.id .. ":" .. node.state.asked
  node.state.text, node.state.path = text, path
  return { ask = { { kind = "mag.schema", id = node.state.question, schema = node.config.answer.value } } }
end

return require("nodes.ports") {
  name = "task",
  outputs = { "Out" },

  open = function() end,

  input = {
    Prompt = function(node, given) return prompt(node, text_of(node, given.content)) end,
    Task = function(node, value) return prompt(node, text_of(node, value, node.config.schema)) end,
  },

  hears = {
    ["mag.schema_result"] = function(node, reply)
      if reply.id ~= node.state.question then return end
      if reply.error then return { fail = reply.error } end
      return { Out = node.state.text .. ANSWER:format(node.state.path, nefor.json.encode(reply.json_schema)) }
    end,
  },

  cancel = function() end,
  close = function() end,
}
