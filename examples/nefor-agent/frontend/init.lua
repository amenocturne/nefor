-- Put the frontend's parts together. frontend/startup.lua starts it and
-- example_agent.lua decides what goes through:
--
--   bus <──> example_agent.lua <──> actor.lua <──> connector.lua <──> terminal
--                                   │  chat/ holds the state and draws it
--                                   └─ switch.lua leaves for another session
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
    refuse = options.refuse,
    failed = options.failed,
    shutdown = options.shutdown,
  }
  stop_display = actor.install {
    exec = options.exec, fold = options.fold,
    display = options.display,
    model = options.model,
    open_link = options.open_link,
    publish = options.publish,
    switch = function(request)
      local disposition = options.can_switch()
      if disposition then begin_switch(request, disposition) end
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
