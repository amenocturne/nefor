// Puts a built nefor together the way a release has it: tools/package-release.ts packs what this makes,
// and tools/install.ts copies it. The flow F-startup starts one.
//
//   bun tools/distribution.ts PROGRAMS FOLDER     from a folder with built programs, such as target/debug
import { chmodSync, cpSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { basename, join, resolve } from "node:path";

export const example = "share/nefor/examples/nefor-agent";
// bin/nefor links here, because nefor finds its engine and the plugins beside its real path.
export const programs = "share/nefor/plugins";
const notPlugins = ["nefor", "nefor-engine", "nefor-lua-executor"];

export function run(...command: string[]) {
  const child = Bun.spawnSync(command, { stdio: ["ignore", "inherit", "inherit"] });
  if (!child.success) throw new Error(`"${command.join(" ")}" failed`);
}

export function output(...command: string[]) {
  const child = Bun.spawnSync(command, { stderr: "inherit" });
  if (!child.success) throw new Error(`"${command.join(" ")}" failed`);
  return child.stdout.toString().trim();
}

/** The programs of everything in plugins/. */
function plugins(repo: string): string[] {
  const { packages } = JSON.parse(output(
    "cargo", "metadata", "--no-deps", "--format-version=1", "--manifest-path", join(repo, "Cargo.toml"),
  ));
  return packages.filter(({ manifest_path }) => manifest_path.startsWith(join(repo, "plugins/")))
    .flatMap(({ targets }) => targets.filter(({ kind }) => kind.includes("bin")).map(({ name }) => name)).sort();
}

/** The commit an example agent takes nefor's Lua from. In the repository it names none. */
const pin = /^(local nefor_commit = )(.*)( -- installed nefor commit)$/m;

export function pinnedCommit(agent: string) {
  return readFileSync(`${agent}/config/packages.lua`, "utf8").match(pin)?.[2].replaceAll('"', "");
}

/** `built` has the programs, and `repo` the commit they were built from. `folder` is made. */
export function assemble(repo: string, built: string, folder: string) {
  if (existsSync(folder)) throw new Error(`${folder} exists already`);
  const share = join(folder, "share/nefor");
  const copy = (from: string, to: string) => cpSync(join(repo, from), join(share, to), { recursive: true });
  mkdirSync(join(folder, "bin"), { recursive: true });
  mkdirSync(join(folder, programs), { recursive: true });
  symlinkSync(`../${programs}/nefor`, join(folder, "bin/nefor"));

  const names = plugins(repo);
  writeFileSync(join(share, "plugins.manifest"), names.map(name => `${name}\n`).join(""));
  for (const name of [...notPlugins, ...names]) {
    cpSync(join(built, name), join(folder, programs, name));
    chmodSync(join(folder, programs, name), 0o755);
  }

  copy("lua", "runtime/lua");
  copy("mag", "runtime/mag");
  for (const name of readdirSync(join(repo, "plugins"))) {
    if (existsSync(join(repo, "plugins", name, "lua"))) copy(`plugins/${name}/lua`, `runtime/plugins/${name}/lua`);
  }
  for (const name of ["LICENSE", "README.md", "CHANGELOG.md"]) copy(name, name);

  copy("examples/nefor-agent", "examples/nefor-agent");
  rmSync(join(folder, example, "tests"), { recursive: true });
  const packages = join(folder, example, "config/packages.lua");
  const lua = readFileSync(packages, "utf8");
  if (pinnedCommit(join(folder, example)) !== "nil") throw new Error(`${packages} has no commit to fill in`);
  const commit = output("git", "-C", repo, "rev-parse", "--verify", "HEAD");
  writeFileSync(packages, lua.replace(pin, `$1"${commit}"$3`));
  cpSync(join(folder, example), join(share, "runtime/examples/nefor-agent"), { recursive: true });
}

if (import.meta.main) {
  const [built, folder] = Bun.argv.slice(2);
  if (!folder) throw new Error(`usage: bun tools/${basename(import.meta.path)} PROGRAMS FOLDER`);
  assemble(resolve(import.meta.dir, ".."), resolve(built), resolve(folder));
}
