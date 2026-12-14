import { existsSync, mkdirSync, mkdtempSync, readdirSync, rmSync, symlinkSync } from "node:fs";

const [channel = "source"] = Bun.argv.slice(2);
const { HOME, PREFIX } = process.env;
if (!HOME) throw new Error("HOME must be set");
const bin = `${PREFIX || `${HOME}/.local`}/bin`;
const root = `${HOME}/.local/share/nefor`;
const privateBin = `${root}/bin`;
const runtime = `${root}/runtime`;
const stamp = "tools/stamp-example-packages.sh";

function run(...argv: string[]) {
  const child = Bun.spawnSync(argv, { stdio: ["inherit", "inherit", "inherit"] });
  if (!child.success) process.exit(child.exitCode || 1);
}
function capture(...argv: string[]) {
  const child = Bun.spawnSync(argv, { stderr: "inherit" });
  if (!child.success) process.exit(child.exitCode || 1);
  return child.stdout.toString().trimEnd();
}
function stagingDirectory(prefix: string) {
  mkdirSync("tmp", { recursive: true });
  const stage = mkdtempSync(`${process.cwd()}/tmp/${prefix}.`);
  process.on("exit", () => rmSync(stage, { recursive: true, force: true }));
  return stage;
}

function replaceRuntime() {
  for (const name of [
    "openai-provider", "tool-gate", "basic-tools", "git-worktree", "reasoner-graph",
    "nefor-tui", "mock-plugin", "generic-provider", "generic-tool", "nefor-combinators",
    "chatgpt-provider", "mag-plugin",
  ]) {
    if (!existsSync(`${bin}/${name}`)) continue;
    rmSync(`${bin}/${name}`);
    console.log(`  removed stale ${bin}/${name} (old install layout)`);
  }
  mkdirSync(bin, { recursive: true });
  mkdirSync(privateBin, { recursive: true });
  rmSync(runtime, { recursive: true, force: true });
}

function installBinaries(from: string, names: string[]) {
  for (const name of names) {
    run("install", "-m", "0755", `${from}/${name}`, `${privateBin}/${name}`);
    console.log(`  ${privateBin}/${name}`);
  }
  for (const name of readdirSync(privateBin)) {
    if (name.startsWith(".") || names.includes(name) || !existsSync(`${privateBin}/${name}`)) continue;
    rmSync(`${privateBin}/${name}`);
    console.log(`  removed stale ${privateBin}/${name}`);
  }
  // The launcher needs its siblings beside its canonical path.
  rmSync(`${bin}/nefor`, { force: true });
  symlinkSync(`${privateBin}/nefor`, `${bin}/nefor`);
  console.log(`  ${bin}/nefor -> ${privateBin}/nefor`);
}

function installSource() {
  run("just", "check", "source-install");
  const revision = capture("git", "rev-parse", "--verify", "HEAD");
  run("just", "prepare", "lua-dependencies", "target/lua-dependencies");
  run("/usr/bin/env", `NEFOR_BUILD_REVISION=${revision}`, "cargo", "build", "--workspace", "--release", "--locked", "--target-dir", "target");
  const stage = stagingDirectory("source-install");
  const plugins = capture("tools/plugin-binaries.sh").split(/\s+/).filter(Boolean);
  const packages = `${stage}/nefor-agent/config/packages.lua`;
  run("cp", "-R", "examples/nefor-agent", `${stage}/nefor-agent`);
  run(stamp, packages, revision);
  run(stamp, "--check", packages, "target/release/nefor");
  run(stamp, "--user-install", packages);
  replaceRuntime();
  mkdirSync(`${runtime}/examples`, { recursive: true });
  run("cp", "-R", "lua", "plugins", "mag", `${runtime}/`);
  run("cp", "-R", `${stage}/nefor-agent`, `${runtime}/examples/`);
  run("cp", "-R", "target/lua-dependencies", `${runtime}/lua-dependencies`);
  installBinaries("target/release", [...plugins, "nefor", "nefor-engine", "nefor-lua-executor"]);
}

function installTarball(tag: string) {
  const os = capture("uname", "-s");
  const machine = capture("uname", "-m");
  const platform = new Map([["Darwin", "apple-darwin"], ["Linux", "unknown-linux-gnu"]]).get(os);
  if (!platform) throw new Error(`unsupported OS: ${os}`);
  const arch = new Map([
    ["arm64", "aarch64"], ["aarch64", "aarch64"], ["x86_64", "x86_64"], ["amd64", "x86_64"],
  ]).get(machine);
  if (!arch) throw new Error(`unsupported arch: ${machine}`);
  const target = `${arch}-${platform}`;
  const url = `https://github.com/amenocturne/nefor/releases/download/${tag}/nefor-${target}.tar.gz`;
  const stage = stagingDirectory("artifact-install");
  const bundle = `${stage}/nefor-${target}`;
  const share = `${bundle}/share/nefor`;
  const packages = `${share}/runtime/examples/nefor-agent/config/packages.lua`;
  console.log(`Downloading ${url}...`);
  run("curl", "-fsSL", url, "-o", `${stage}/nefor.tar.gz`);
  run("tar", "-xzf", `${stage}/nefor.tar.gz`, "-C", stage);
  run(stamp, "--check", packages, `${bundle}/bin/nefor`);
  run(stamp, "--user-install", packages);
  replaceRuntime();
  run("cp", "-R", `${share}/runtime`, runtime);
  const plugins = `${share}/plugins`;
  installBinaries(plugins, readdirSync(plugins).filter(name => !name.startsWith(".")));
}

switch (channel) {
  case "source":
    installSource();
    break;
  case "latest":
    if (Bun.which("brew")) {
      console.log("Installing nefor via brew (amenocturne/tap)...");
      run("brew", "install", "amenocturne/tap/nefor");
    } else {
      console.log("brew not on PATH; falling back to stable tarball download.");
      const json = capture("curl", "-fsSL", "https://api.github.com/repos/amenocturne/nefor/releases/latest");
      const tag = JSON.parse(json).tag_name;
      if (!tag) throw new Error("Could not resolve latest release tag from GitHub API.");
      installTarball(tag);
    }
    break;
  case "nightly":
    installTarball("nightly");
    break;
  default:
    console.error(`unknown channel '${channel}'; expected source | latest | nightly`);
    process.exit(1);
}
