import { mkdirSync, rmSync, writeFileSync } from "node:fs";

function run(command: string, ...args: string[]) {
  const child = Bun.spawnSync([...command.split(" "), ...args], {
    stdio: ["inherit", "inherit", "inherit"],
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
run("just test build-version");
console.log("=== TEST LANE: full deterministic ===");
run("cargo run --quiet -p nefor-cargo-test-harness -- --lane full", timeout);
process.env.NEFOR_CARGO_METADATA_FILE = metadata;
run("just test release-bundle true");
run("just test tui-scenarios true");
run("just test docs");
run("just test session-inspector");
