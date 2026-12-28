local message_type = require("nefor.message_type")

return {
  inspect = message_type.new("mag.inspect"),
  inspected = message_type.new("mag.inspected"),
  load = message_type.new("mag.load"),
  build = message_type.new("mag.build"),
  loaded = message_type.new("mag.loaded"),
  error = message_type.new("mag.error"),
  execute = message_type.new("mag.execute"),
  kill_run = message_type.new("mag.kill_run"),
  interrupt_run = message_type.new("mag.interrupt_run"),
  deferred_reply = message_type.new("mag.deferred_reply"),
  deferred_reply_received = message_type.new("mag.deferred_reply_received"),
  run_result = message_type.new("mag.run_result"),
  hello = message_type.new("mag.hello"),

  run_started = message_type.new("mag.run_started"),
  nodes_declared = message_type.new("mag.nodes_declared"),
  actor_spawned = message_type.new("mag.actor_spawned"),
  actor_ready = message_type.new("mag.actor_ready"),
  actor_busy = message_type.new("mag.actor_busy"),
  actor_idle = message_type.new("mag.actor_idle"),
  actor_killed = message_type.new("mag.actor_killed"),
  run_complete = message_type.new("mag.run_complete"),
  run_failed = message_type.new("mag.run_failed"),
  arrival = message_type.new("mag.arrival"),
  firing = message_type.new("mag.firing"),
}
