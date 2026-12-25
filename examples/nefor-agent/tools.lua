-- The config's own tools, and yours. The skill tool is the first.
--
-- A tool is something a model can call. To add one, put it into the list below, and name it
-- in mag/lib/nefor/toolsets.json for the agents that may call it. This one would
-- work, after `local tool = require("libs.tool")`:
--
--   tool.define {
--     name = "count_words",
--     description = "Count the words of a text.",
--     parameters = { type = "object", properties = { text = { type = "string" } }, required = { "text" } },
--     display = require("nefor.tool_display").generic("count words"), -- how the chat shows a call
--     permission = "ReadOnly", -- an agent needs at least this policy to have it
--     -- What a call means, for an agent with each policy: "safe", or { "unsure", reason } or
--     -- { "denied", reason }. It can be a function of the arguments. `describe` is what the
--     -- model is told about that.
--     approval = {
--       ReadOnly = { decide = "safe", describe = tool.nothing },
--       Default = { decide = "safe", describe = tool.nothing },
--     },
--     prepare = tool.nothing,
--     execute = function(args, call)
--       local _, count = args.text:gsub("%S+", "")
--       call.ok(tostring(count)) -- or call.err("why not")
--     end,
--   },
--
-- While `execute` runs, nothing else in nefor's Lua does. So a tool that has to wait, for
-- a program or a web page, starts that and calls `call.ok` when it is there. lua/libs/tool
-- says the rest.
local skills = require("skills")

-- `settings` is what is chosen (runtime/settings.lua). A model gets no more than
-- `max_bytes` of a result.
return function(settings, max_bytes)
  local tools = {
    skills.tool(settings.skills_folders, max_bytes),
  }
  if settings.compaction_policy.kind ~= "Disabled" then tools[#tools + 1] = require("self_compact") end
  return tools
end
