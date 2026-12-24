// Builds one commit of nefor and packs it for release:
//
//   bun tools/package-release.ts TARGET OUTPUT [REVISION]
//
// OUTPUT gets nefor-TARGET/, nefor-TARGET.tar.gz and its .sha256. What is packed comes only from
// REVISION, checked out separately; the scripts that pack it are this checkout's.
import { createHash } from "node:crypto";
import { lstatSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { basename, dirname, join, resolve } from "node:path";

const repo = resolve(import.meta.dir, "..");

const platforms: Record<string, { os: string; arch: string }> = {
  "aarch64-apple-darwin": { os: "Darwin", arch: "arm64" },
  "x86_64-unknown-linux-gnu": { os: "Linux", arch: "x86_64" },
  "aarch64-unknown-linux-gnu": { os: "Linux", arch: "aarch64" },
};
// bin/nefor points here, because nefor finds its engine beside its real path.
const programs = "share/nefor/plugins";

type Where = { cwd?: string; env?: Record<string, string | undefined> };

function run(command: string[], { cwd = repo, env = process.env }: Where = {}) {
  const child = Bun.spawnSync(command, { cwd, env, stdio: ["ignore", "inherit", "inherit"] });
  if (!child.success) throw new Error(`"${command.join(" ")}" failed`);
}

function capture(command: string[], { cwd = repo, env = process.env }: Where = {}) {
  const child = Bun.spawnSync(command, { cwd, env, stderr: "inherit" });
  if (!child.success) throw new Error(`"${command.join(" ")}" failed`);
  return child.stdout.toString().trim();
}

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
    const [, ...libraries] = capture(["otool", "-L", program]).split("\n").map(line => line.trim());
    const foreign = libraries.filter(library => !/^(\/usr\/lib|\/System\/Library)\//.test(library));
    if (foreign.length) throw new Error(`${name} needs libraries other Macs don't have: ${foreign.join(", ")}`);
    const version = capture(["otool", "-l", program]).match(/\bminos (\S+)/);
    if (!version) throw new Error(`${name} doesn't say which macOS it needs`);
    versions.push(version[1]);
  }
  return versions.sort(new Intl.Collator("en", { numeric: true }).compare).at(-1);
}

/** Describes the release in RUNTIME.json, lists its files in SHA256SUMS and packs it. */
export function finish(release: string, target: string, commits: { runtime: string; producer: string }) {
  const version = capture([join(release, "bin/nefor"), "--version"]);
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
  run(["tar", "-czf", archive, basename(release)], {
    cwd: dirname(release),
    env: { ...process.env, COPYFILE_DISABLE: "1" }, // Without macOS's own extra files.
  });
  writeFileSync(`${archive}.sha256`, `${sha256(archive)}  ${basename(archive)}\n`);
  console.log(JSON.stringify(description, null, 2));
  console.log(`archive: ${archive}`);
}

function build(target: string, source: string, commit: string) {
  const cache = resolve(repo, process.env.CARGO_TARGET_DIR || "target/package");
  const description = capture(
    ["git", "describe", "--tags", "--always", "--long", "--abbrev=40", "--match", "v[0-9]*.[0-9]*.[0-9]*"],
    { cwd: source },
  );
  const env = {
    ...process.env,
    CARGO_TARGET_DIR: cache,
    NEFOR_VERSION_OVERRIDE: description.replace(/^v/, ""),
    NEFOR_BUILD_REVISION: commit,
  };
  run(["cargo", "build", "--workspace", "--release", "--locked", "--target", target], { cwd: source, env });
  return join(cache, target, "release");
}

function packageRelease(target: string, output: string, revision: string) {
  const host = { os: capture(["uname", "-s"]), arch: capture(["uname", "-m"]) };
  const wanted = platforms[target];
  if (!wanted) throw new Error(`unknown target ${target}; expected ${Object.keys(platforms).join(", ")}`);
  if (host.os !== wanted.os || host.arch !== wanted.arch) {
    throw new Error(`${target} has to be built on ${wanted.os} ${wanted.arch}, and this is ${host.os} ${host.arch}`);
  }
  if (process.env.NEFOR_VERSION_OVERRIDE) throw new Error("NEFOR_VERSION_OVERRIDE would give the release a false version");
  if (capture(["git", "status", "--porcelain"])) throw new Error("commit your changes before packaging");
  const commits = {
    runtime: capture(["git", "rev-parse", "--verify", "--end-of-options", `${revision}^{commit}`]),
    producer: capture(["git", "rev-parse", "HEAD"]),
  };

  mkdirSync(dirname(output), { recursive: true });
  mkdirSync(output); // Fails if there is one already.
  const source = join(output, "source");
  const release = join(output, `nefor-${target}`);
  run(["git", "worktree", "add", "--detach", source, commits.runtime]);
  try {
    const binaries = build(target, source, commits.runtime);
    run(["tools/bundle-release.sh", binaries, release], { env: { ...process.env, NEFOR_RELEASE_SOURCE_ROOT: source } });
    if (wanted.os === "Darwin") {
      for (const name of readdirSync(join(release, programs))) {
        run(["codesign", "--force", "--sign", "-", join(release, programs, name)]);
      }
    }
    finish(release, target, commits);
  } finally {
    run(["git", "worktree", "remove", "--force", source]);
  }
}

if (import.meta.main) {
  const [target, output, revision = "HEAD"] = Bun.argv.slice(2);
  if (!target || !output) {
    console.error("usage: bun tools/package-release.ts TARGET OUTPUT [REVISION]");
    process.exit(2);
  }
  try {
    packageRelease(target, resolve(repo, output), revision);
  } catch (error) {
    console.error(`package-release: ${error.message}`);
    process.exit(1);
  }
}
