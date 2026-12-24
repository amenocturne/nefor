// One selection for the whole workspace: run package by package, Cargo resolves
// features again for each one and rebuilds what they share.
const tests = [
  "capability_tools_lua_test",
  "capability_tools_test",
  "conversation_manager_test",
  "eof",
  "event_log_test",
  "example_tool_gate_test",
  "exec_usage",
  "frontend_lua_test",
  "lag",
  "lines",
  "message_type_test",
  "nefor_api",
  "nefor_pm_test",
  "newtypes_test",
  "program",
  "read_only_tools_test",
  "screen",
  "sse",
  "tool_constructor_test",
];
for (const command of [
  // Some of the tests launch these binaries. The default lane builds the same set.
  ["cargo", "build", "--workspace", "--locked", "--lib", "--bins", "--tests"],
  ["cargo", "test", "--workspace", "--locked", "--lib", "--bins", ...tests.flatMap(name => ["--test", name])],
]) {
  const child = Bun.spawnSync(command, { stdio: ["inherit", "inherit", "inherit"] });
  if (!child.success) process.exit(child.exitCode || 1);
}
