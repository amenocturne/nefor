-- What the others hear when a program stops. init.lua calls this from the program's
-- `on_exit`, after the last thing it wrote.
--
-- Whoever waits for an answer of that program is told first, so nobody waits for ever.
-- Then, unless nefor is ending anyway, the person hears about it. Without the gate or the
-- file tools the conversation can go on; every call that needs them fails and says why.
-- Without any other program it can't, and init.lua ends the session.
local chat_protocol = require("nefor.chat_protocol")
local envelope = require("core.envelope")

-- `opts`:
--
--   tools (runtime/tools.lua), providers, mag    who may wait
--   instructions   the start waits for Git, if this folder has skills
return function(opts)
  local tools = opts.tools

  return function(name, code, stopping)
    tools.files.dependency_lost(name)
    tools.actions.process_lost(name)
    if name == "mag" then
      envelope.emit_as("example-agent", nil, require("nefor.agentic_loop_protocol").mag_lost {
        message = "MAG transport capability was lost; accepted outcomes are unknown",
      })
    end
    for _, provider in ipairs(opts.providers) do provider.process_lost(name) end
    if name == tools.files.name or name == tools.gate.name then
      opts.mag.deliver { kind = "mag.tool_dependency_lost", dependency = name }
    end
    if name == tools.files.name then
      -- It waits behind the calls the gate still holds, to read a folder's instructions.
      tools.gate.deliver("nefor-agent", { kind = "tool.file_source_lost", dependency = name })
    end
    if opts.instructions then opts.instructions.process_lost(name, code) end
    if stopping then return end

    -- The chat shows popups from this sender.
    envelope.emit_as("example-agent", nil, chat_protocol.popup {
      level = "error", title = "plugin stopped", source = "nefor-agent",
      message = ("%s stopped (%s)"):format(name, code),
    })
  end
end
