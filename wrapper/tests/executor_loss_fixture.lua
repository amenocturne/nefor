local mode = nefor.runtime.argv[1]
function dispatch() end
nefor.plugins.spawn {
  name = "witness",
  command = { "/bin/sh", "-c", "printf 'trigger\\n'; cat >/dev/null" },
}
function invoke_from_plugin_batch()
  if mode == "lose" then os.exit(29) end
  nefor.engine.shutdown { code = 0, reason = "fixture quit", grace_ms = 1000 }
end
