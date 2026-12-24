import { realDa } from "./prepare-real-da.ts";

function run(command: string, ...args: string[]) {
  const child = Bun.spawnSync([...command.split(" "), ...args], {
    stdio: ["inherit", "inherit", "inherit"],
    // Bun does not hand later changes to its own environment to children.
    env: { ...process.env },
  });
  if (!child.success) process.exit(child.exitCode || 1);
}

const [timeout = "1800"] = Bun.argv.slice(2);
// Tests never download; the lane fetches the pinned classifier once, unless the caller names one.
process.env.NEFOR_TEST_REAL_DA ||= await realDa();
run("just test build-version");
run("bun --no-env-file tools/run-cargo-tests.ts full", timeout);
run("just test release-bundle true");
run("just test tui-scenarios true");
run("just test docs");
run("just test session-inspector");
