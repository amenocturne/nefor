for (const command of [
  "cargo test -p openai-provider",
  "cargo test -p chatgpt-provider --features full-tests",
  "cargo test -p nefor-lua-executor --test example_provider_test",
]) {
  const child = Bun.spawnSync(command.split(" "), { stdio: ["inherit", "inherit", "inherit"] });
  if (!child.success) process.exit(child.exitCode || 1);
}
