-- Tell the users of a stopped process before deciding whether the session can carry on.
return function(opts)
  local shutdown = opts.shutdown
  local bus, chat_protocol = require("core.envelope"), require("nefor.chat_protocol")
  return function(observation)
    local peer = observation.peer
    opts.basic_tools.dependency_lost(peer)
    opts.actions.on_process_observation(observation)
    opts.lead_workflow.on_process_observation(observation)
    for _, spec in ipairs(opts.providers) do spec.on_process_observation(observation) end

    if peer == opts.file_source or peer == opts.tool_gate then
      opts.mag.deliver { kind = "mag.tool_dependency_lost", dependency = peer }
    end
    if peer == opts.file_source then
      -- Queue the notice behind the gate's inputs held for instruction discovery.
      opts.gate.deliver("nefor-agent", { kind = "tool.file_source_lost", dependency = peer })
    end
    local instructions = opts.instructions()
    if instructions then instructions.on_process_observation(observation) end
    if observation.kind ~= "exit" then return end
    local outcome = observation.outcome
    if not shutdown.stopping() then
      -- The frontend takes popups from "example-agent" on the bus. During a
      -- shutdown every plugin exits on purpose, so only an earlier exit is news.
      local detail = outcome.reason or outcome.code or outcome.signal or outcome.kind
      bus.emit_as("example-agent", nil, chat_protocol.popup {
        level = "error", title = "plugin stopped", source = "nefor-agent",
        message = string.format("%s stopped (%s)", peer, tostring(detail)),
      })
      local cli_process_exit = opts.cli_process_exit()
      if cli_process_exit then cli_process_exit(peer)
      elseif peer ~= opts.file_source and peer ~= opts.tool_gate then
        shutdown.exited(peer)
        shutdown.stop(outcome.kind == "clean_exit" and 0 or 1)
      end
    end
    shutdown.exited(peer)
  end
end
