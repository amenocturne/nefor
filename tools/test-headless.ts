for (const command of [
  "just test executor example_startup_test",
  "just test executor example_agentic_cli_test",
  "just test executor example_sessions_test",
  "just test executor example_agentic_workflow_test",
  "just test executor example_lead_workflow_test",
  "just test executor agentic_cli_mock_e2e",
]) {
  const child = Bun.spawnSync(command.split(" "), { stdio: ["inherit", "inherit", "inherit"] });
  if (!child.success) process.exit(child.exitCode || 1);
}
