const [channel = "source", mode = "safe"] = Bun.argv.slice(2);
const formula = "amenocturne/tap/nefor";
function run(...argv: string[]) {
  const child = Bun.spawnSync(argv, { stdio: ["inherit", "inherit", "inherit"] });
  if (!child.success) process.exit(child.exitCode || 1);
}

run("just", "install", "nefor", channel);
let nefor: string;
if (channel === "latest" && Bun.which("brew")) {
  const brew = Bun.spawnSync(["brew", "--prefix", formula], { stderr: "inherit" });
  if (!brew.success) process.exit(brew.exitCode || 1);
  const keg = brew.stdout.toString().trimEnd();
  nefor = `${keg}/bin/nefor`;
  run("just", "install", "example", mode, nefor, `${keg}/share/nefor/examples/nefor-agent`);
} else {
  const prefix = process.env.PREFIX || `${process.env.HOME}/.local`;
  nefor = `${prefix}/bin/nefor`;
  run("just", "install", "example", mode);
  console.log(`Make sure ${prefix}/bin is on PATH.`);
}
run(nefor, "run", "--prepare-packages");
