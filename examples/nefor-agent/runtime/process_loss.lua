-- What happens when a program stops, or its pipe breaks. The executor says so in an
-- observation, after the last thing the program wrote.
--
-- Whoever waits for an answer of that program is told first, so nobody waits for ever.
-- Then, unless nefor is ending anyway, the person hears about it. Without the gate or the
-- file tools the conversation can go on; every call that needs them fails and says why.
-- Without any other program it can't, and the session ends.
local chat_protocol = require("nefor.chat_protocol")
local envelope = require("core.envelope")

-- `opts`:
--
--   tools (runtime/tools.lua), providers, mag    who may wait
--   instructions   the start waits for Git, if this folder has skills
--   on_exit(name)  `nefor exec` fails what it was asked and ends by itself
--   shutdown
return function(opts)
  local tools, shutdown = opts.tools, opts.shutdown

  local function tell(observation)
    local name = observation.peer
    tools.files.dependency_lost(name)
    tools.actions.on_process_observation(observation)
    if name == "mag" then
      envelope.emit_as("example-agent", nil, require("nefor.agentic_loop_protocol").mag_lost {
        message = "MAG transport capability was lost; accepted outcomes are unknown",
      })
    end
    for _, provider in ipairs(opts.providers) do provider.on_process_observation(observation) end
    if name == tools.files.name or name == tools.gate.name then
      opts.mag.deliver { kind = "mag.tool_dependency_lost", dependency = name }
    end
    if name == tools.files.name then
      -- It waits behind the calls the gate still holds, to read a folder's instructions.
      tools.gate.deliver("nefor-agent", { kind = "tool.file_source_lost", dependency = name })
    end
    if opts.instructions then opts.instructions.on_process_observation(observation) end
  end

  local function show(name, outcome)
    local why = outcome.reason or outcome.code or outcome.signal or outcome.kind
    -- The chat shows popups from this sender.
    envelope.emit_as("example-agent", nil, chat_protocol.popup {
      level = "error", title = "plugin stopped", source = "nefor-agent",
      message = ("%s stopped (%s)"):format(name, why),
    })
  end

  return function(observation)
    -- Only a clean exit after our own EOF is expected. Other programs can
    -- still fail while MAG finishes its graphs, or while draining their input.
    if observation.kind == "exit" and observation.outcome.kind == "clean_exit"
        and shutdown.input_closed(observation.peer) then
      return shutdown.exited(observation.peer)
    end
    tell(observation)
    if observation.kind ~= "exit" then return end
    local name, outcome = observation.peer, observation.outcome
    if not shutdown.stopping() then
      show(name, outcome)
      if opts.on_exit then opts.on_exit(name)
      elseif name ~= tools.files.name and name ~= tools.gate.name then
        shutdown.exited(name)
        shutdown.stop(outcome.kind == "clean_exit" and 0 or 1)
      end
    end
    shutdown.exited(name)
  end
end
