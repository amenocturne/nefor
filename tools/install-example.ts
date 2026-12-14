import { lstatSync, mkdirSync, rmSync, statSync } from "node:fs";
import { dirname } from "node:path";

const [mode = "safe", binary, source] = Bun.argv.slice(2);
const { HOME, XDG_CONFIG_HOME, PREFIX } = process.env;
if (!HOME) throw new Error("HOME must be set");
const dest = `${XDG_CONFIG_HOME || `${HOME}/.config`}/nefor`;
const engine = binary || `${PREFIX || `${HOME}/.local`}/bin/nefor`;
const example = source || `${HOME}/.local/share/nefor/runtime/examples/nefor-agent`;

if (!["safe", "force", "fresh"].includes(mode)) {
  console.error("Expected safe, force or fresh.");
  process.exit(2);
}
if (mode === "safe" && lstatSync(dest, { throwIfNoEntry: false })) {
  console.log(`  ${dest} already exists; leaving it alone.`);
  process.exit(0);
}
if (!statSync(`${example}/init.lua`, { throwIfNoEntry: false })?.isFile()) {
  console.error(`Missing installed example agent at ${example}. Run 'just install all source' or use a matching release bundle.`);
  process.exit(1);
}
const check = Bun.spawnSync([
  "tools/stamp-example-packages.sh", "--check", `${example}/config/packages.lua`, engine,
], { stdio: ["inherit", "inherit", "inherit"] });
if (!check.success) process.exit(check.exitCode || 1);

if (mode === "force") rmSync(dest, { recursive: true, force: true });
mkdirSync(dirname(dest), { recursive: true });
mkdirSync(dest, { recursive: mode !== "fresh" });
let copied = false;
try {
  const copy = Bun.spawnSync(["cp", "-R", `${example}/.`, `${dest}/`], {
    stdio: ["inherit", "inherit", "inherit"],
  });
  copied = copy.success;
  if (!copied) process.exitCode = copy.exitCode || 1;
} finally {
  if (!copied && mode === "fresh") rmSync(dest, { recursive: true, force: true });
}
if (copied) console.log(`  ${dest} (copied from ${example})`);
