const tree = Bun.spawnSync([
  "cargo", "tree", "--locked", "-p", "nefor", "--all-features", "--target", "all",
  "-e", "normal,build,dev", "--prefix", "none", "--format", "{p}",
], { stderr: "inherit" });
if (!tree.success) process.exit(tree.exitCode || 1);
const banned = tree.stdout.toString().split("\n").filter(line => /^mlua(-sys)? /.test(line));
if (banned.length) {
  console.log(banned.join("\n"));
  console.error("The engine must not depend on mlua");
  process.exit(1);
}

const grep = Bun.spawnSync(["grep", "-rnF", "init.lua", "engine/src"], {
  stdio: ["inherit", "inherit", "inherit"],
});
if (grep.success) console.error("The engine must not load Lua config");
if (grep.exitCode !== 1) process.exit(1);
