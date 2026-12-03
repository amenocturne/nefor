-- Assemble the projection actor, connector and graceful session handoff.
local actor = require("frontend.actor")
local connector = require("frontend.connector")
local switch = require("frontend.switch")

local M = {}

function M.install(options)
  local connection
  local begin_switch = switch.install {
    on_flushed = options.on_flushed,
    new_id = options.new_id,
    publish = options.publish,
    handoff = function(request, accepted)
      options.retire()
      connection.handoff(request, accepted)
    end,
    check_resume = options.check_resume,
    reject = options.reject,
    failed = options.failed,
    shutdown = options.shutdown,
  }
  actor.install {
    fold = options.fold,
    display = options.display,
    inputs = options.inputs,
    publish = options.publish,
    switch = function(request)
      local admitted, disposition = options.admit_switch(request)
      if admitted then begin_switch(admitted, disposition) end
    end,
    quit = options.quit,
    failed = options.failed,
    connect = function(receive)
      connection = connector.open(options.command, options.channel, receive, options.failed)
      return connection
    end,
  }
end

return M
