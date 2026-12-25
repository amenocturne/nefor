-- The `check` node of an agent whose answer has a type: whether the file that the agent wrote
-- (task.lua) holds a value of it.
--
--   Written ──> the file is read ──> MAG checks it ──> Out, with Right: the value
--                                                  └─> Out, with Left: what is wrong with it
--
-- The words of a Left are for the agent, which hears them and corrects its file.
local answer_file = require("nodes.answer_file")

local function left(text) return { Out = { constructor = "Left", value = text } } end

local function problems_of(validation)
  local problems = {}
  if validation.error then
    local where = validation.error.line and (" (line %d, column %d)"):format(validation.error.line, validation.error.column) or ""
    problems[1] = "- it isn't JSON: " .. validation.error.message .. where
  end
  for _, violation in ipairs(validation.violations or {}) do
    problems[#problems + 1] = ("- %s: %s"):format(violation.path, violation.message)
  end
  return table.concat(problems, "\n")
end

return require("nodes.ports") {
  name = "check",
  outputs = { "Out" },

  open = function(node) node.state.asked = 0 end,

  input = {
    -- What the agent said at the end isn't its answer.
    Written = function(node)
      local path, problem = answer_file.path(node)
      if not path then return { fail = problem } end
      local text
      text, problem = nefor.fs.read(path)
      if not text then
        return left(("Your answer isn't in its file yet (%s). Write it to `%s`, and then finish again."):format(problem, path))
      end
      node.state.asked, node.state.path = node.state.asked + 1, path
      node.state.question = node.id .. ":" .. node.state.asked
      return { ask = { { kind = "mag.schema", id = node.state.question, schema = node.config.schema, source = text } } }
    end,
  },

  hears = {
    ["mag.schema_result"] = function(node, reply)
      if reply.id ~= node.state.question then return end
      if reply.error then return { fail = reply.error } end
      if reply.validation.ok then return { Out = { constructor = "Right", value = reply.validation.value } } end
      return left(("What is in `%s` isn't a value of the type that you were asked for:\n%s\n\nCorrect the file, and then finish again.")
        :format(node.state.path, problems_of(reply.validation)))
    end,
  },

  cancel = function() end,
  close = function() end,
}
