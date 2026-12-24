-- Tools for agents: what a model reads about one, what a call means, and what it does.
--
--   local tool = require("libs.tool")
--   local write = tool.define {
--     name = "write_note",
--     description = "...",              -- or function(request) -> text, for one that isn't
--                                       -- offered to all agents
--     parameters = { type = "object", properties = { ... }, required = { ... } },
--     display = { compact = ..., expanded = ..., result = ... },  -- how the chat shows a call,
--                                       -- see lua/nefor/tool_display.lua
--     permission = "ReadOnly",          -- the policy an agent needs at least to have the tool
--     approval = {
--       ReadOnly = {
--         decide = { "denied", "it writes a note" },
--         describe = "Your approval policy is ReadOnly, so every call to this tool is rejected.",
--       },
--       Default = {
--         decide = function(args, call)
--           if args.draft then return "safe" end
--           return "unsure", "it publishes the note"
--         end,
--         describe = tool.nothing,
--       },
--     },
--     prepare = tool.nothing,           -- or function(args, call)
--     execute = function(args, call) call.ok(output) end,
--
--     -- These can be left out:
--     validate = function(args) end,
--     cancel = function(call) end,      -- stops a call that runs
--     context = { folders = { ... } },  -- which arguments name folders, for the gate
--     execution = { kind = "routed" },  -- who runs it, for the gate
--     workflow_only = true,             -- only for nodes of workflows, not for agents
--   }
--
-- What a tool leaves out is an error when the config starts, and not a default. "It has
-- none" is said with `tool.nothing`.
--
-- ## Arguments
--
-- They are checked before any function of the tool sees them, and the caller reads what is
-- wrong: ``write_note: argument `file` must ...``. The schema can have the keywords of
-- lua/nefor/json_schema.lua. For a rule that needs words of its own there is
-- `validate(args)`, which returns the problem. It comes before the schema, so arguments can
-- be missing or of another type then.
--
-- ## May it run?
--
-- For each approval policy, `decide` says what a call means to an agent with it: `safe`,
-- `unsure` and why, or `denied` and why; or nil and a problem when that can't be said. It is
-- fixed or a function. One that needs time returns `tool.deferred` and calls
-- `call.decided(result, reason)` later. `describe` is added to the description that an
-- agent with this policy reads. What follows from a decision, such as asking the person,
-- is the gate's business.
--
-- `prepare` comes before the decision, for something the person should see before
-- answering, such as a file with what the call brought. It can end the call with `call.err`.
--
-- ## Sources
--
-- A source offers tools under one name on the bus and answers their calls:
--
--   local source = tool.source { name = "notes", tools = { write } }
--   actor.spawn(tool.actor { source = source, gate = "tool-gate" })
--
--   source.advertise(gate)    <gate>.tools.advertise, when the gate has started
--   source.prepare(body)      notes.tool.prepare { id, name, args, approval_policy }: runs
--                             `prepare` and `decide`; tool.prepared { id, decision, reason }
--   source.invoke(body)       notes.tool.invoke, with the same id or for a call that nobody
--                             had to decide about: runs `execute`; tool.result { id, ... }
--   source.cancel(body)       notes.tool.cancel { id }: no result comes any more
--   source.receive(body)      any of the last three
--   source.result(id, fields) ends a call by its id, also one that was cancelled
--
-- `execute` answers with `call.ok(output, fields)` or `call.err(message, fields)`, now or
-- later; `fields` are put next to them in the result. `call.stream(stream, text)` says
-- something meanwhile, and `call.settled()` whether it has ended. `call.request` is the
-- message that asked for it.
--
-- toolsets.lua, beside this file, says which tools an agent has.

local definition = require("libs.tool.definition")
local source = require("libs.tool.source")
local toolsets = require("libs.tool.toolsets")

return {
  define = definition.define,
  nothing = definition.nothing,
  deferred = definition.deferred,
  source = source.new,
  actor = source.actor,
  request_tool_specs = toolsets.request_tool_specs,
  validate_toolsets = toolsets.validate_toolsets,
  decision = toolsets.decision,
}
