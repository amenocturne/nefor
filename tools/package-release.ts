// Builds one commit of nefor and packs it for release (docs/source-install.md):
//
//   just build package TARGET OUTPUT [REVISION]
//
// OUTPUT gets nefor-TARGET/, nefor-TARGET.tar.gz and its .sha256. What is packed comes only from
// REVISION, checked out separately; the scripts that pack it are this checkout's.
import { createHash } from "node:crypto";
import { lstatSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { basename, dirname, join, resolve } from "node:path";
import { assemble, output, programs, run } from "./distribution.ts";

const platforms: Record<string, { os: string; arch: string }> = {
  "aarch64-apple-darwin": { os: "Darwin", arch: "arm64" },
  "x86_64-unknown-linux-gnu": { os: "Linux", arch: "x86_64" },
  "aarch64-unknown-linux-gnu": { os: "Linux", arch: "aarch64" },
};

function sha256(path: string) {
  return createHash("sha256").update(readFileSync(path)).digest("hex");
}

/** Every file of the release, with its checksum, in the format `shasum -c` reads. */
function checksums(release: string, folder = ""): string {
  return readdirSync(join(release, folder)).sort().map(name => {
    const path = join(folder, name);
    if (path === "SHA256SUMS" || path === "bin/nefor") return "";
    const entry = lstatSync(join(release, path));
    if (entry.isDirectory()) return checksums(release, path);
    if (!entry.isFile()) throw new Error(`a release holds only files and folders: ${path}`);
    return `${sha256(join(release, path))}  ${path}\n`;
  }).join("");
}

/** The oldest macOS all the programs run on. They may use only libraries every Mac has. */
export function minimumMacos(folder: string) {
  const versions = ["14.0"]; // The oldest we support.
  for (const name of readdirSync(folder)) {
    const program = join(folder, name);
    const [, ...libraries] = output("otool", "-L", program).split("\n").map(line => line.trim());
    const foreign = libraries.filter(library => !/^(\/usr\/lib|\/System\/Library)\//.test(library));
    if (foreign.length) throw new Error(`${name} needs libraries other Macs don't have: ${foreign.join(", ")}`);
    const version = output("otool", "-l", program).match(/\bminos (\S+)/);
    if (!version) throw new Error(`${name} doesn't say which macOS it needs`);
    versions.push(version[1]);
  }
  return versions.sort(new Intl.Collator("en", { numeric: true }).compare).at(-1);
}

/** Describes the release in RUNTIME.json, lists its files in SHA256SUMS and packs it. */
export function finish(release: string, target: string, commits: { runtime: string; producer: string }) {
  const version = output(join(release, "bin/nefor"), "--version");
  if (!version.endsWith(commits.runtime)) throw new Error(`built from ${commits.runtime}, but nefor says "${version}"`);
  const description = {
    arch: platforms[target].arch,
    engine_version: version,
    kind: "nefor-runtime",
    ...(target === "aarch64-apple-darwin" && { minimum_macos: minimumMacos(join(release, programs)) }),
    os: platforms[target].os,
    plugins: readFileSync(join(release, "share/nefor/plugins.manifest"), "utf8").trim().split("\n"),
    producer_commit: commits.producer,
    runtime_commit: commits.runtime,
    schema_version: 1,
    target,
  };
  writeFileSync(join(release, "RUNTIME.json"), JSON.stringify(description, null, 2) + "\n");
  writeFileSync(join(release, "SHA256SUMS"), checksums(release));

  const archive = `${release}.tar.gz`;
  // COPYFILE_DISABLE: without macOS's own extra files.
  run("env", "COPYFILE_DISABLE=1", "tar", "-czf", archive, "-C", dirname(release), basename(release));
  writeFileSync(`${archive}.sha256`, `${sha256(archive)}  ${basename(archive)}\n`);
  console.log(JSON.stringify(description, null, 2));
  console.log(`archive: ${archive}`);
}

/** Returns the folder with the programs. */
function build(target: string, source: string) {
  const { CARGO_TARGET_DIR = "target/package" } = process.env;
  const version = output("git", "-C", source, "describe", "--tags", "--always", "--long", "--abbrev=40",
    "--match", "v[0-9]*.[0-9]*.[0-9]*").replace(/^v/, "");
  run("env", `NEFOR_VERSION_OVERRIDE=${version}`, "cargo", "build", "--workspace", "--release", "--locked",
    "--target", target, "--target-dir", CARGO_TARGET_DIR, "--manifest-path", join(source, "Cargo.toml"));
  return join(CARGO_TARGET_DIR, target, "release");
}

function packageRelease(target: string, folder: string, revision: string) {
  const host = { os: output("uname", "-s"), arch: output("uname", "-m") };
  const wanted = platforms[target];
  if (!wanted) throw new Error(`unknown target ${target}; expected ${Object.keys(platforms).join(", ")}`);
  if (host.os !== wanted.os || host.arch !== wanted.arch) {
    throw new Error(`${target} has to be built on ${wanted.os} ${wanted.arch}, and this is ${host.os} ${host.arch}`);
  }
  if (output("git", "status", "--porcelain")) throw new Error("commit your changes before packaging");
  const commits = {
    runtime: output("git", "rev-parse", "--verify", "--end-of-options", `${revision}^{commit}`),
    producer: output("git", "rev-parse", "HEAD"),
  };

  mkdirSync(dirname(folder), { recursive: true });
  mkdirSync(folder); // Fails if there is one already.
  const source = join(folder, "source");
  const release = join(folder, `nefor-${target}`);
  run("git", "worktree", "add", "--detach", source, commits.runtime);
  try {
    assemble(source, build(target, source), release);
    if (wanted.os === "Darwin") {
      for (const name of readdirSync(join(release, programs))) {
        run("codesign", "--force", "--sign", "-", join(release, programs, name));
      }
    }
    finish(release, target, commits);
  } finally {
    run("git", "worktree", "remove", "--force", source);
  }
}

if (import.meta.main) {
  const [target, folder, revision = "HEAD"] = Bun.argv.slice(2);
  if (!target || !folder) {
    console.error("usage: just build package TARGET OUTPUT [REVISION]");
    process.exit(2);
  }
  try {
    packageRelease(target, resolve(folder), revision);
  } catch (error) {
    console.error(`package-release: ${error.message}`);
    process.exit(1);
  }
}
