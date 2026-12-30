// Puts a built nefor together the way a release has it: distribution/package-release.ts packs what this makes,
// and distribution/install.ts copies it. The flow F-startup starts one.
//
//   bun distribution/assemble.ts PROGRAMS FOLDER     from a folder with built programs, such as target/debug
import { chmodSync, cpSync, existsSync, mkdirSync, readdirSync, statSync, symlinkSync, writeFileSync } from "node:fs";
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

/** `built` has the programs, and `repo` is what they were built from. `folder` is made. */
export function assemble(repo: string, built: string, folder: string) {
  if (existsSync(folder)) throw new Error(`${folder} exists already`);
  const share = join(folder, "share/nefor");
  const copy = (from: string, to: string) => cpSync(join(repo, from), join(share, to), {
    recursive: true,
    filter: path => !["tests", "AGENTS.md"].includes(basename(path)),
  });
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
  // Old revisions use mag/. A checkout can leave that folder behind with only Finder metadata.
  const hasLibrary = (root: string) => statSync(join(repo, root, "lib/nefor.mag"), { throwIfNoEntry: false })?.isFile();
  if (hasLibrary("plugins/mag")) {
    for (const folder of ["lib", "docs", "examples"]) {
      copy(`plugins/mag/${folder}`, `runtime/plugins/mag/${folder}`);
    }
  } else if (hasLibrary("mag")) {
    copy("mag", "runtime/mag");
  } else {
    throw new Error(`Missing MAG library in ${repo}: expected plugins/mag/lib/nefor.mag or mag/lib/nefor.mag`);
  }
  for (const name of readdirSync(join(repo, "plugins"))) {
    if (existsSync(join(repo, "plugins", name, "lua"))) copy(`plugins/${name}/lua`, `runtime/plugins/${name}/lua`);
  }
  for (const name of ["LICENSE", "README.md", "CHANGELOG.md"]) copy(name, name);

  copy("examples/nefor-agent", "examples/nefor-agent");
  cpSync(join(folder, example), join(share, "runtime/examples/nefor-agent"), { recursive: true });
}

if (import.meta.main) {
  const [built, folder] = Bun.argv.slice(2);
  if (!folder) throw new Error(`usage: bun distribution/${basename(import.meta.path)} PROGRAMS FOLDER`);
  assemble(resolve(import.meta.dir, ".."), resolve(built), resolve(folder));
}
