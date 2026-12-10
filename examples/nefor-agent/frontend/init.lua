-- Assemble the projection actor, connector and graceful session handoff.
local actor = require("frontend.actor")
local connector = require("frontend.connector")
local switch = require("frontend.switch")

local M = {}

function M.install(options)
  local connection, stop_display
  local begin_switch = switch.install {
    on_flushed = options.on_flushed,
    new_id = options.new_id,
    publish = options.publish,
    handoff = function(request, accepted)
      options.retire()
      stop_display()
      connection.handoff(request, accepted)
    end,
    check_resume = options.check_resume,
    reject = options.reject,
    failed = options.failed,
    shutdown = options.shutdown,
  }
  stop_display = actor.install {
    fold = options.fold,
    display = options.display,
    model = options.model,
    report_size = options.report_size,
    open_link = options.open_link,
    publish = options.publish,
    switch = function(request)
      local admitted, disposition = options.admit_switch(request)
      if admitted then begin_switch(admitted, disposition) end
    end,
    quit = options.quit,
    failed = options.failed,
    connect = function(receive)
      connection = connector.open(options.channel, receive, options.failed, options.lost)
      return connection
    end,
  }
end

return M
