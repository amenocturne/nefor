import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { realDa } from "./prepare-real-da.ts";

function run(command: string, ...args: string[]) {
  const child = Bun.spawnSync([...command.split(" "), ...args], {
    stdio: ["inherit", "inherit", "inherit"],
    // Bun does not hand later changes to its own environment to children.
    env: { ...process.env },
  });
  if (!child.success) process.exit(child.exitCode || 1);
}

const [timeout = "7200"] = Bun.argv.slice(2);
mkdirSync("tmp", { recursive: true });
const metadata = `${process.cwd()}/tmp/prepared-test-metadata.${crypto.randomUUID()}`;
process.on("exit", () => rmSync(metadata, { force: true }));
const cargo = Bun.spawnSync(["cargo", "metadata", "--no-deps", "--format-version", "1"], {
  stderr: "inherit",
});
if (!cargo.success) process.exit(cargo.exitCode || 1);
writeFileSync(metadata, cargo.stdout, { mode: 0o600 });
// Tests never download; the lane fetches the pinned classifier once, unless the caller names one.
process.env.NEFOR_TEST_REAL_DA ||= await realDa();
run("just test build-version");
console.log("=== TEST LANE: full deterministic ===");
run("cargo run --quiet -p nefor-cargo-test-harness -- --lane full", timeout);
process.env.NEFOR_CARGO_METADATA_FILE = metadata;
run("just test release-bundle true");
run("just test tui-scenarios true");
run("just test docs");
run("just test session-inspector");
