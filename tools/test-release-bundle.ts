import { resolve } from "node:path";

const [prepared = "false", binaries] = Bun.argv.slice(2);
const target = resolve(process.env.CARGO_TARGET_DIR || "target");
function run(...argv: string[]) {
  const child = Bun.spawnSync(argv, { stdio: ["inherit", "inherit", "inherit"] });
  if (!child.success) process.exit(child.exitCode || 1);
}
if (prepared !== "true") run("cargo", "build", "--workspace", "--locked");
run("tools/test-release-bundle.sh", binaries || `${target}/debug`);
