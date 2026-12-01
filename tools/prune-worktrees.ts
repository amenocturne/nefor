import { lstatSync, readFileSync, readdirSync, realpathSync, statSync } from "node:fs";
import { dirname, isAbsolute, join, normalize, relative, sep } from "node:path";
import { directoryKey, qualifiedHost } from "./prune-worktree-mounts";

const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
const text = (bytes: Uint8Array) => decoder.decode(bytes);
const gitEnv = {
  ...Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith("GIT_"))),
  LC_ALL: "C",
  GIT_OPTIONAL_LOCKS: "0",
  GIT_NO_LAZY_FETCH: "1",
  GIT_ALLOW_PROTOCOL: "",
  GIT_NO_REPLACE_OBJECTS: "1",
  GIT_GRAFT_FILE: "/dev/null",
};

function git(cwd: string, args: string[], options: { allowed?: number[]; stdin?: Uint8Array; reportOnStderr?: boolean } = {}) {
  const { allowed = [0], stdin, reportOnStderr = false } = options;
  const result = Bun.spawnSync([
    "git", "-c", "core.fsmonitor=false", "-c", "core.ignoreStat=false",
    "-c", "core.symlinks=true", "-c", "core.fileMode=true", "-c", "core.checkStat=default", "-c", "core.trustctime=true",
    "-c", "core.untrackedCache=false", "-c", "core.hooksPath=/dev/null",
    "-c", "advice.graftFileDeprecated=false", ...args,
  ], { cwd, env: gitEnv, stdin, timeout: 60_000 });
  if (!allowed.includes(result.exitCode) || (!reportOnStderr && result.stderr.length)) {
    throw new Error(`git ${args.slice(0, args[0] === "worktree" ? 2 : 1).join(" ")} failed or warned`);
  }
  return result;
}

function nulFields(bytes: Uint8Array): string[] {
  const fields = text(bytes).split("\0");
  if (fields.pop() !== "") throw new Error("incomplete NUL-delimited output");
  return fields;
}

function gitLine(cwd: string, ...args: string[]) {
  const line = text(git(cwd, args).stdout);
  if (!line.endsWith("\n") || line.length < 2) throw new Error("missing Git result");
  return line.slice(0, -1);
}

type Worktree = { path: string; head?: string; locked: boolean; prunable: boolean; bare: boolean };

function registrations(cwd: string): Worktree[] {
  const trees: Worktree[] = [];
  let current: Worktree | undefined;
  for (const field of nulFields(git(cwd, ["worktree", "list", "--porcelain", "-z"]).stdout)) {
    const space = field.indexOf(" ");
    const key = space === -1 ? field : field.slice(0, space);
    const value = space === -1 ? "" : field.slice(space + 1);
    if (!current && key === "worktree" && isAbsolute(value)) {
      current = { path: value, locked: false, prunable: false, bare: false };
    } else if (current && key === "") {
      trees.push(current);
      current = undefined;
    } else if (current && key === "HEAD" && /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/.test(value)) {
      current.head = value;
    } else if (current && (key === "locked" || key === "prunable" || key === "bare")) {
      current[key] = true;
    } else if (!current || (key !== "branch" && key !== "detached")) {
      throw new Error("unrecognized Git worktree registration");
    }
  }
  if (current || trees.length === 0) throw new Error("incomplete Git worktree inventory");
  return trees;
}

function below(root: string, path: string) {
  const suffix = relative(root, path);
  return suffix !== "" && suffix !== ".." && !suffix.startsWith(`..${sep}`) && !isAbsolute(suffix);
}

function onDisk(path: string) {
  try {
    return lstatSync(path, { bigint: true });
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
    throw error;
  }
}

type Inspection = { keep: string } | { directories: Set<string> };
const keep = (reason: string): Inspection => ({ keep: reason });

function checkTreeContents(root: string): Inspection {
  const device = lstatSync(dirname(root), { bigint: true }).dev;
  const directories = new Set<string>();
  const pending = [root];
  while (pending.length) {
    const dir = pending.pop()!;
    const info = lstatSync(dir, { bigint: true });
    const key = directoryKey(info);
    if (!info.isDirectory() || info.dev !== device || directories.has(key)) {
      return keep("contains a mount point or changing directory");
    }
    directories.add(key);
    const entries = readdirSync(dir, { withFileTypes: true });
    // Do not follow symlinks or read ignored files. A .git file can belong to
    // a linked worktree of an entirely different repository; bare repos have no .git.
    const names = new Set(entries.map((entry) => entry.name.toLowerCase()));
    if ((dir !== root && names.has(".git")) || (names.has("head") && names.has("objects"))) {
      return keep("contains a nested Git repository or worktree");
    }
    for (const entry of entries) {
      if (entry.isDirectory()) pending.push(join(dir, entry.name));
      else if (!entry.isFile() && !entry.isSymbolicLink()) return keep("contains a special file");
    }
  }
  return { directories };
}

function checkStatus(cwd: string) {
  const index = nulFields(git(cwd, ["ls-files", "-v", "--stage", "-z"]).stdout);
  const paths: string[] = [];
  for (const entry of index) {
    const match = /^H (100644|100755|120000) [0-9a-f]+ 0\t([\s\S]+)$/.exec(entry);
    if (!match) return "index contains conflicts, submodules, or flags that can hide changes";
    paths.push(match[2]);
  }
  // Refreshing tracked status may invoke a clean filter. Don't run external
  // drivers, even in a dry-run, or disable them and guess at cleanliness.
  if (paths.length) {
    const attributes = nulFields(git(cwd, ["check-attr", "-z", "--stdin", "filter"], {
      stdin: new TextEncoder().encode(paths.join("\0") + "\0"),
    }).stdout);
    if (attributes.length !== paths.length * 3 || paths.some((path, i) =>
      attributes[3 * i] !== path || attributes[3 * i + 1] !== "filter" ||
      !["unspecified", "unset"].includes(attributes[3 * i + 2]))) {
      return "tracked files may require a Git filter";
    }
  }
  const status = nulFields(git(cwd, ["status", "--porcelain=v1", "-z", "--no-renames",
    "--untracked-files=all", "--ignored=traditional", "--ignore-submodules=none"]).stdout);
  for (const entry of status) {
    const path = entry.slice(3);
    if (entry.startsWith("?? ") || entry.startsWith("!! ")) {
      if (entry.startsWith("?? ") && path.startsWith("plugins/mag/output-drafts/")) continue;
      if (entry.startsWith("!! ") && path.startsWith("target/")) continue;
      return entry.startsWith("?? ") ? "has other untracked files" : "has other ignored data";
    }
    return "has staged or unstaged tracked changes";
  }
}

function overlapsMount(path: string) {
  const mount = Bun.spawnSync([process.execPath, "--no-env-file",
    join(import.meta.dir, "prune-worktree-mounts.ts"), path], {
    timeout: 10_000, killSignal: "SIGKILL",
    env: { ...process.env, BUN_RUNTIME_TRANSPILER_CACHE_PATH: "0" },
  });
  const decision = text(mount.stdout);
  if (!mount.success || mount.stderr.length || (decision !== "clear\n" && decision !== "overlap\n")) {
    throw new Error("could not establish mount boundaries");
  }
  return decision === "overlap\n";
}

function registrationDir(path: string, root: string) {
  const gitfile = join(path, ".git");
  if (!onDisk(gitfile)?.isFile()) return;
  // rev-parse can resolve away aliases. Check the gitfile's path as written
  // before trusting it to identify the entry that worktree remove unlinks.
  const admin = /^gitdir: (.+)\n$/s.exec(text(readFileSync(gitfile)))?.[1];
  if (!admin || !isAbsolute(admin) || normalize(admin) !== admin || dirname(admin) !== root ||
      !below(root, admin) || !onDisk(admin)?.isDirectory() || realpathSync(admin) !== admin) return;
  return admin;
}

function eligible(primary: string, root: string, original: Worktree, trees: Worktree[]): Inspection {
  const { path } = original;
  const matches = trees.filter((tree) => tree.path === path);
  const [current] = matches;
  if (!current || matches.length !== 1 || current.head !== original.head) {
    return keep("registration or HEAD changed or ambiguous");
  }
  if (current.locked) return keep("locked");
  if (!current.head || current.prunable || current.bare) {
    return keep("missing, stale, bare, or unborn worktree");
  }
  if (overlapsMount(path)) return keep("worktree overlaps a mount point");
  if (!onDisk(path)?.isDirectory()) return keep("missing or non-directory worktree");
  if (realpathSync(root) !== root || realpathSync(path) !== path) return keep("path is not canonical");
  if (trees.slice(1).some((other) => below(path, other.path) || below(other.path, path))) {
    return keep("nested registered worktrees");
  }
  const commonDir = gitLine(primary, "rev-parse", "--path-format=absolute", "--git-common-dir");
  const admin = registrationDir(path, join(commonDir, "worktrees"));
  if (!admin) return keep("Git registration path is not a canonical entry under the common worktrees directory");
  if (overlapsMount(admin)) return keep("Git registration overlaps a mount point");
  const backlink = join(admin, "gitdir");
  if (!onDisk(backlink)?.isFile() || text(readFileSync(backlink)) !== join(path, ".git") + "\n") {
    return keep("Git registration does not point back to the checkout");
  }
  if (gitLine(path, "rev-parse", "--show-toplevel") !== path ||
      gitLine(path, "rev-parse", "--path-format=absolute", "--git-common-dir") !== commonDir ||
      gitLine(path, "rev-parse", "--absolute-git-dir") !== admin) {
    return keep("checkout does not match the registration");
  }
  const activity = ["index.lock", "HEAD.lock", "MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD",
    "REBASE_HEAD", "rebase-merge", "rebase-apply", "sequencer", "BISECT_START"];
  if (activity.some((name) => onDisk(join(admin, name)))) return keep("Git operation in progress");
  const contents = checkTreeContents(path);
  if ("keep" in contents) return contents;
  const adminContents = checkTreeContents(admin);
  if ("keep" in adminContents) return keep(`Git registration ${adminContents.keep}`);
  const status = checkStatus(path);
  if (status) return keep(status);
  const head = gitLine(path, "rev-parse", "--verify", "HEAD^{commit}");
  if (head !== current.head) return keep("checkout HEAD changed");
  const main = gitLine(primary, "show-ref", "--verify", "--hash", "refs/heads/main");
  if (git(primary, ["merge-base", "--is-ancestor", head, main], { allowed: [0, 1] }).exitCode === 1) {
    return keep("HEAD is not reachable from local main");
  }
  return { directories: new Set([...contents.directories, ...adminContents.directories]) };
}

async function developerPids() {
  const child = Bun.spawn(["/bin/ps", "-axo", "pid=,uid=,stat="], {
    stdout: "pipe", stderr: "pipe", env: { ...process.env, LC_ALL: "C" }, timeout: 10_000,
  });
  const [out, err, code] = await Promise.all([child.stdout.text(), child.stderr.text(), child.exited]);
  if (code !== 0 || err) throw new Error("ps failed");
  const uid = process.geteuid!();
  const pids = new Set<number>();
  for (const line of out.trimEnd().split("\n")) {
    const match = /^\s*(\d+)\s+(\d+)\s+(\S+)\s*$/.exec(line);
    if (!match) throw new Error("unrecognized ps output");
    const pid = Number(match[1]);
    if (Number(match[2]) === uid && pid !== child.pid && !match[3].startsWith("Z")) pids.add(pid);
  }
  if (!pids.has(process.pid)) throw new Error("ps did not report this process");
  return pids;
}

function macCwds() {
  // Use Apple's lsof, which has no on-disk device-cache support. Device and
  // inode identify the directory even through aliases or non-UTF-8 paths.
  const { stdout, stderr, exitCode } = Bun.spawnSync([
    "/usr/sbin/lsof", "-nP", "-a", "-u", String(process.geteuid!()), "-d", "cwd", "-F0pfDi",
  ], { env: { ...process.env, LC_ALL: "C" }, timeout: 15_000 });
  if (exitCode !== 0 || stderr.length || stdout.at(-1) !== 10) {
    throw new Error("lsof unavailable or reported a warning");
  }
  const cwds = new Map<number, string>();
  let pid: number | undefined;
  for (const record of text(stdout).slice(0, -1).split("\n")) {
    const processField = /^p(\d+)\0$/.exec(record);
    if (processField) {
      pid = Number(processField[1]);
      continue;
    }
    const cwd = /^fcwd\0D(0x[0-9a-f]+)\0i(\d+)\0$/i.exec(record);
    if (!cwd || pid === undefined || cwds.has(pid)) throw new Error("inconclusive lsof cwd output");
    cwds.set(pid, directoryKey({ dev: BigInt(cwd[1]), ino: BigInt(cwd[2]) }));
    pid = undefined;
  }
  return cwds;
}

async function checkCwd(directories: Set<string>) {
  const selfCwd = directoryKey(statSync(".", { bigint: true }));
  for (let attempt = 0; attempt < 3; attempt++) {
    const cwdOf = macCwds();
    if (cwdOf.get(process.pid) !== selfCwd) throw new Error("OS cwd inspection did not identify this process's cwd");
    const after = await developerPids();
    let missing = false;
    for (const pid of after) {
      const cwd = cwdOf.get(pid);
      if (!cwd) missing = true;
      else if (directories.has(cwd)) return "a developer process has cwd inside the worktree or its Git registration";
    }
    if (!missing) return;
  }
  throw new Error("could not establish cwd for all developer processes");
}

async function run(dryRun: boolean) {
  const unqualified = "mount and cwd inspection are only qualified on Apple Silicon macOS";
  if (!qualifiedHost && !dryRun) throw new Error(`removal disabled: ${unqualified}`);
  const [first, ...linked] = registrations(process.cwd());
  if (first.bare) throw new Error("requires a primary checkout");
  const primary = realpathSync(first.path);
  const root = join(primary, ".worktrees");
  let removed = 0, wouldRemove = 0, kept = 0, failed = 0;
  for (const tree of linked) {
    const label = JSON.stringify(tree.path);
    try {
      if (!below(root, tree.path)) {
        console.log(`keep ${label}: outside the primary .worktrees/`);
        kept++;
        continue;
      }
      const inspect = async (trees: Worktree[]) => {
        const result = eligible(primary, root, tree, trees);
        return "keep" in result ? result.keep : await checkCwd(result.directories);
      };
      let reason = qualifiedHost ? await inspect([first, ...linked]) : unqualified;
      // Recheck, but do not mistake the snapshots for an atomic check-and-remove.
      if (!reason && !dryRun) reason = await inspect(registrations(primary));
      if (reason) {
        console.log(`keep ${label}: ${reason}`);
        kept++;
      } else if (dryRun) {
        console.log(`would remove ${label}: landed and no protected data or cwd found`);
        wouldRemove++;
      } else {
        git(primary, ["worktree", "remove", "--force", "--", tree.path]);
        console.log(`removed ${label}: landed and no protected data or cwd found`);
        removed++;
      }
    } catch (error) {
      const reason = error instanceof Error && !("code" in error) ? error.message : "filesystem or inspection error";
      console.error(`unable to prune ${label}: ${reason}`);
      failed++;
    }
  }
  if (removed > 0) {
    // remove already unregisters the target. An expired or malformed entry
    // elsewhere is not ours to clean up, even if Git would prune it now.
    const args = ["worktree", "prune", "--verbose", "--expire=never"];
    const preview = git(primary, [...args, "--dry-run"], { reportOnStderr: true });
    if (preview.stdout.length || preview.stderr.length) {
      console.log("skipped registration prune: it would affect unrelated registrations");
    } else {
      git(primary, args);
      console.log("checked registration prune: no unrelated entries selected");
    }
  }
  console.log(`removed=${removed} would-remove=${wouldRemove} kept=${kept} failed=${failed}`);
  if (failed) process.exitCode = 1;
}

const args = process.argv.slice(2);
if (args.length > 1 || (args.length === 1 && args[0] !== "--dry-run")) {
  console.error("usage: just prune-worktrees [--dry-run]");
  process.exitCode = 2;
} else {
  try {
    await run(args.length === 1);
  } catch (error) {
    console.error(`prune-worktrees: ${error instanceof Error && !("code" in error) ? error.message : "inspection failed"}`);
    process.exitCode = 1;
  }
}
