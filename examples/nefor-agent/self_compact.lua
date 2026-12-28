-- The tool with which an agent asks to have its conversation compacted. It does nothing: the
-- call and its result go through the agent's `compact` node on their way to the model
-- (nodes/compact.lua). That does it, and the model reads there what came of it.
--
-- plugins/mag/lib/nefor/agent.mag gives an agent this tool together with that node. A toolset can't
-- name it, since without the node a call would do nothing.
local tool = require("libs.tool")
local display = require("nefor.tool_display")

return tool.define {
  name = "self_compact",
  description = "Compact the current context after a context-usage notice has been received. Takes no arguments.",
  parameters = { type = "object", properties = {}, additionalProperties = false },
  display = display.generic("compact context"),
  workflow_only = true,
  permission = "ReadOnly",
  approval = {
    ReadOnly = { decide = "safe", describe = tool.nothing },
    Default = { decide = "safe", describe = tool.nothing },
  },
  prepare = tool.nothing,
  execute = function(_, call) call.ok("Asked for a compaction.") end,
}
