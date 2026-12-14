const repo = process.cwd();
const env = process.env;
if (!env.HOME) throw new Error("HOME must be set");
env.NEFOR_DEV_DIR = repo;
env.NEFOR_CONFIG_DIR = `${repo}/examples/nefor-agent`;
env.NEFOR_DATA_DIR = `${env.HOME}/.local/share/nefor-example`;
env.NEFOR_SESSIONS_DIR = `${env.NEFOR_DATA_DIR}/sessions`;
env.CARGO_TARGET_DIR = `${repo}/target`;
delete env.NEFOR_EXECUTABLE_ROOT;
delete env.NEFOR_LOG_FILE;
delete env.NEFOR_LOG_STDERR;

for (const argv of [
  ["cargo", "build", "--workspace", "--locked", "--target-dir", env.CARGO_TARGET_DIR],
  [`${repo}/target/debug/nefor`, ...Bun.argv.slice(2)],
]) {
  const child = Bun.spawnSync(argv, { stdio: ["inherit", "inherit", "inherit"] });
  if (!child.success) process.exit(child.exitCode || 1);
}
