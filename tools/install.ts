// Installs nefor for the person who runs it (examples/nefor-agent/docs/installation.md):
//
//   just install all [CHANNEL] [safe|force]             the programs, and the example agent as the config
//   just install nefor [CHANNEL]                        only the programs
//   just install example [safe|force] [NEFOR] [AGENT]   only the config, from what is installed
//
// CHANNEL is `source`, which builds this checkout, or a release: `latest` or `nightly`. All of them
// come as the same folder (distribution.ts), and it is copied: the programs to ~/.local/share/nefor/bin,
// with a link to `nefor` in ~/.local/bin, and the example agent to ~/.config/nefor. Only Homebrew
// keeps the programs in a folder of its own. `safe` leaves a config that is there alone, and `force`
// deletes it first.
import { cpSync, existsSync, lstatSync, mkdirSync, mkdtempSync, rmSync, symlinkSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { assemble, example, output, pinnedCommit, programs, run } from "./distribution.ts";

const { HOME, PREFIX = `${HOME}/.local`, XDG_CONFIG_HOME = `${HOME}/.config` } = process.env;
if (!HOME) throw new Error("HOME must be set");
const home = `${HOME}/.local/share/nefor`;
const config = `${XDG_CONFIG_HOME}/nefor`;
const formula = "amenocturne/tap/nefor";

type Installed = { nefor: string; agent: string };
const own: Installed = { nefor: `${PREFIX}/bin/nefor`, agent: `${home}/runtime/examples/nefor-agent` };

function build(folder: string) {
  for (const tool of ["git", "cc", "cargo"]) {
    if (!Bun.which(tool)) throw new Error(`nefor can't be built without ${tool} (see docs/source-install.md)`);
  }
  run("cargo", "build", "--workspace", "--release", "--locked", "--target-dir", "target");
  assemble(resolve(import.meta.dir, ".."), "target/release", folder);
}

function download(tag: string, folder: string) {
  const systems = { darwin: "apple-darwin", linux: "unknown-linux-gnu" };
  const processors = { arm64: "aarch64", x64: "x86_64" };
  const name = `nefor-${processors[process.arch]}-${systems[process.platform]}`;
  const url = `https://github.com/amenocturne/nefor/releases/download/${tag}/${name}.tar.gz`;
  console.log(`Downloading ${url}...`);
  mkdirSync(folder);
  run("curl", "-fsSL", url, "-o", `${folder}.tar.gz`);
  run("tar", "-xzf", `${folder}.tar.gz`, "--strip-components=1", "-C", folder);
}

function latestTag() {
  return JSON.parse(output("curl", "-fsSL", "https://api.github.com/repos/amenocturne/nefor/releases/latest")).tag_name;
}

function installPrograms(channel: string): Installed {
  if (channel === "latest" && Bun.which("brew")) {
    run("brew", "install", formula);
    const keg = output("brew", "--prefix", formula);
    return { nefor: `${keg}/bin/nefor`, agent: `${keg}/${example}` };
  }

  mkdirSync("tmp", { recursive: true });
  const temporary = mkdtempSync(resolve("tmp/install."));
  try {
    const folder = `${temporary}/nefor`;
    if (channel === "source") build(folder);
    else if (channel === "latest") download(latestTag(), folder);
    else if (channel === "nightly") download("nightly", folder);
    else throw new Error(`unknown channel ${channel}; expected source, latest or nightly`);

    for (const [from, to] of [[programs, "bin"], ["share/nefor/runtime", "runtime"]]) {
      rmSync(`${home}/${to}`, { recursive: true, force: true });
      cpSync(`${folder}/${from}`, `${home}/${to}`, { recursive: true });
      console.log(`  ${home}/${to}`);
    }
  } finally {
    rmSync(temporary, { recursive: true });
  }
  mkdirSync(dirname(own.nefor), { recursive: true });
  rmSync(own.nefor, { force: true });
  symlinkSync(`${home}/bin/nefor`, own.nefor);
  console.log(`  ${own.nefor} -> ${home}/bin/nefor`);
  console.log(`Make sure ${dirname(own.nefor)} is on PATH.`);
  return own;
}

function installExample({ nefor, agent }: Installed, mode: string) {
  if (mode === "safe" && lstatSync(config, { throwIfNoEntry: false })) {
    console.log(`  ${config} already exists; leaving it alone.`);
    return;
  }
  if (!existsSync(`${agent}/init.lua`)) throw new Error(`no example agent at ${agent}. Run \`just install all\`.`);
  const commit = pinnedCommit(agent);
  const version = output(nefor, "--version");
  if (!commit || !version.endsWith(commit)) {
    throw new Error(`the example agent in ${agent} is for commit ${commit}, and ${nefor} says "${version}". Install both together: \`just install all\`.`);
  }
  rmSync(config, { recursive: true, force: true });
  cpSync(agent, config, { recursive: true });
  console.log(`  ${config} (copied from ${agent})`);
}

const [what, ...args] = Bun.argv.slice(2);
try {
  const mode = what === "example" ? args[0] : args[1];
  if (what !== "nefor" && !["safe", "force"].includes(mode)) throw new Error(`expected safe or force, not ${mode}`);
  if (what === "nefor") {
    installPrograms(args[0]);
  } else if (what === "example") {
    const [, nefor, agent] = args;
    installExample({ nefor: nefor || own.nefor, agent: agent || own.agent }, mode);
  } else {
    const installed = installPrograms(args[0]);
    installExample(installed, mode);
    run(installed.nefor, "--prepare-packages");
  }
} catch (error) {
  console.error(`install: ${error.message}`);
  process.exit(1);
}
