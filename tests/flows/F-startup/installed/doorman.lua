-- Start the actual provider without opening the door or asking a model.
require("plugins")
local openai = require("openai")
local start = openai.start
openai.start = function(options)
  options.on_ready = function() nefor.engine.exit(0) end
  options.on_exit = function() nefor.engine.exit(1) end
  return assert(start(options):connect())
end
require("doormen.model")
