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
  // A nonexistent child disables grafts without Git's graft-file advice.
  // In particular `git cherry` warns when pointed at the existing /dev/null.
  GIT_GRAFT_FILE: "/dev/null/disabled-git-grafts",
};

function git(cwd: string, args: string[], options: { allowed?: number[]; stdin?: Uint8Array } = {}) {
  const { allowed = [0], stdin } = options;
  const result = Bun.spawnSync([
    "git", "-c", "core.fsmonitor=false", "-c", "core.ignoreStat=false",
    "-c", "core.symlinks=true", "-c", "core.fileMode=true", "-c", "core.checkStat=default", "-c", "core.trustctime=true",
    "-c", "core.untrackedCache=false", "-c", "core.hooksPath=/dev/null",
    "-c", "advice.graftFileDeprecated=false", ...args,
  ], { cwd, env: gitEnv, stdin, timeout: 60_000 });
  if (!allowed.includes(result.exitCode) || result.stderr.length) {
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

type Keep = { keep: string };
type Removal = "normal" | "force";
type Inspection = Keep | { directories: Set<string> };
const keep = (reason: string): Keep => ({ keep: reason });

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

function checkStatus(cwd: string): Keep | { removal: Removal } {
  const index = nulFields(git(cwd, ["ls-files", "-v", "--stage", "-z"]).stdout);
  const paths: string[] = [];
  for (const entry of index) {
    const match = /^H (100644|100755|120000) [0-9a-f]+ 0\t([\s\S]+)$/.exec(entry);
    if (!match) return keep("index contains conflicts, submodules, or flags that can hide changes");
    if (match[2].startsWith("tmp/")) return keep("has tracked files under root tmp/");
    paths.push(match[2]);
  }
  // Refreshing tracked status may invoke a clean filter. Don't run external
  // drivers, even in a dry-run, or disable them and guess at cleanliness.
  if (paths.length) {
    // check-attr prints the same tokens for sentinel states and for literal
    // driver names. Without excluding those drivers, status is not read-only.
    const ambiguous = git(cwd, ["config", "--name-only", "--get-regexp",
      "^filter\\.(unset|unspecified)\\.(clean|process)$"], { allowed: [0, 1] });
    if (ambiguous.exitCode !== 1 || ambiguous.stdout.length) {
      return keep("tracked files may require a Git filter");
    }
    const attributes = nulFields(git(cwd, ["check-attr", "-z", "--stdin", "filter"], {
      stdin: new TextEncoder().encode(paths.join("\0") + "\0"),
    }).stdout);
    if (attributes.length !== paths.length * 3 || paths.some((path, i) =>
      attributes[3 * i] !== path || attributes[3 * i + 1] !== "filter" ||
      !["unspecified", "unset"].includes(attributes[3 * i + 2]))) {
      return keep("tracked files may require a Git filter");
    }
  }
  if (git(cwd, ["ls-files", "--resolve-undo", "-z"]).stdout.length) {
    return keep("index has conflict recovery records");
  }
  const status = nulFields(git(cwd, ["status", "--porcelain=v1", "-z", "--no-renames",
    "--untracked-files=all", "--ignored=traditional", "--ignore-submodules=none"]).stdout);
  let removal: Removal = "normal";
  for (const entry of status) {
    const path = entry.slice(3);
    if (entry.startsWith("?? ") || entry.startsWith("!! ")) {
      // Git's non-force removal accepts ignored files, but not untracked drafts.
      if (entry.startsWith("?? ") && path.startsWith("plugins/mag/output-drafts/")) {
        removal = "force";
        continue;
      }
      if (entry.startsWith("!! ") && (path.startsWith("target/") || path.startsWith("tmp/"))) continue;
      return keep(entry.startsWith("?? ") ? "has other untracked files" : "has other ignored data");
    }
    return keep("has staged or unstaged tracked changes");
  }
  return { removal };
}

function errorDetail(error: unknown) {
  if (!(error instanceof Error)) return "unknown error";
  const { code, syscall } = error as NodeJS.ErrnoException;
  return code ? [syscall, code].filter(Boolean).join(" ") : error.message;
}

function overlapsMount(path: string, subject: "worktree" | "Git registration") {
  try {
    const mount = Bun.spawnSync([process.execPath, "--no-env-file",
      join(import.meta.dir, "prune-worktree-mounts.ts"), path], {
      timeout: 10_000, killSignal: "SIGKILL",
      env: { ...process.env, BUN_RUNTIME_TRANSPILER_CACHE_PATH: "0" },
    });
    const decision = text(mount.stdout);
    if (mount.success && !mount.stderr.length && (decision === "clear\n" || decision === "overlap\n")) {
      return decision === "overlap\n";
    }
  } catch (error) {
    throw new Error(`could not establish mount boundaries for ${subject}: ${errorDetail(error)}`);
  }
  throw new Error(`could not establish mount boundaries for ${subject}`);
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

// Git's files backend can present an absolute filesystem symlink to a
// removed registration's HEAD as a non-symbolic ref. Verify storage as
// well as Git's view: a regular loose ref or an unshadowed packed ref.
function durableRefCheck(commonDir: string, oidLength: number) {
  const oid = new RegExp(`^[0-9a-f]{${oidLength}}$`);
  const packedPath = join(commonDir, "packed-refs");
  let packed: Set<string> | undefined;
  function pathFor(ref: string) {
    const components = ref.split("/");
    if (!ref.startsWith("refs/heads/") || components.some((part) => !part || part === "." || part === "..")) return;
    let path = commonDir;
    for (const part of components.slice(0, -1)) {
      path = join(path, part);
      const entry = onDisk(path);
      if (entry && !entry.isDirectory()) return;
    }
    return join(path, components.at(-1)!);
  }
  return (ref: string, id: string, symbolic = "") => {
    const path = pathFor(ref);
    if (!path || !oid.test(id)) return false;
    const loose = onDisk(path);
    if (loose) {
      const contents = symbolic ? `ref: ${symbolic}` : id;
      return loose.isFile() && loose.size <= BigInt(Buffer.byteLength(contents) + 2) &&
        text(readFileSync(path)).trimEnd() === contents;
    }
    if (symbolic) return false;
    if (!packed) packed = new Set(onDisk(packedPath)?.isFile() ? text(readFileSync(packedPath)).split("\n") : []);
    return packed.has(`${id} ${ref}`);
  };
}

const branchFields = "--format=%(refname)%09%(objectname)%09%(symref)";

// A branch name must not disappear as a side effect of pruning. Common
// direct branches and simple aliases to them are provably independent of
// linked checkouts. If branch storage is unusual, fail closed for this scan.
function localBranchesAreDurable(root: string, durableRef: ReturnType<typeof durableRefCheck>) {
  const out = text(git(root, ["for-each-ref", branchFields, "refs/heads/"]).stdout);
  if (!out.endsWith("\n")) return false;
  const direct = new Map<string, string>();
  const aliases: [string, string, string][] = [];
  for (const line of out.slice(0, -1).split("\n")) {
    const [ref, id, sym, extra] = line.split("\t");
    if (sym === undefined || extra !== undefined || !durableRef(ref, id, sym)) return false;
    if (sym) aliases.push([ref, id, sym]);
    else direct.set(ref, id);
  }
  return aliases.every(([, id, target]) => direct.get(target) === id);
}

function landed(root: string, main: string, head: string, durableRef: ReturnType<typeof durableRefCheck>) {
  if (git(root, ["merge-base", "--is-ancestor", head, main], { allowed: [0, 1] }).exitCode === 0) {
    return true;
  }
  if (gitLine(root, "rev-parse", "--is-shallow-repository") !== "false") return false;
  // Patch-equivalence is not identity. Without a local branch retaining this
  // exact history, removing a detached checkout could delete its last name.
  const branches = text(git(root, ["for-each-ref", branchFields,
    "--contains", head, "refs/heads/"]).stdout);
  if (!branches.split("\n").some((line) => {
    const [ref, id, sym, extra] = line.split("\t");
    return sym === "" && extra === undefined && durableRef(ref, id);
  })) return false;
  // `git cherry` reports patch equivalence, but elides e.g. merge commits.
  // Require exact coverage of HEAD's missing commits, not just no '+' lines.
  const missing = new Set(gitLine(root, "rev-list", head, `^${main}`).split("\n"));
  const oid = new RegExp(`^[0-9a-f]{${head.length}}$`);
  if (missing.size === 0 || [...missing].some((id) => !oid.test(id))) return false;
  const result = text(git(root, ["cherry", main, head]).stdout);
  if (!result.endsWith("\n")) return false;
  for (const line of result.slice(0, -1).split("\n")) {
    if (!line.startsWith("- ") || !missing.delete(line.slice(2))) return false;
  }
  return missing.size === 0;
}

function eligible(primary: string, root: string, original: Worktree, trees: Worktree[]) {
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
  if (overlapsMount(path, "worktree")) return keep("worktree overlaps a mount point");
  if (!onDisk(path)?.isDirectory()) return keep("missing or non-directory worktree");
  if (realpathSync(root) !== root || realpathSync(path) !== path) return keep("path is not canonical");
  if (trees.slice(1).some((other) => below(path, other.path) || below(other.path, path))) {
    return keep("nested registered worktrees");
  }
  const commonDir = gitLine(primary, "rev-parse", "--path-format=absolute", "--git-common-dir");
  const admin = registrationDir(path, join(commonDir, "worktrees"));
  if (!admin) return keep("Git registration path is not a canonical entry under the common worktrees directory");
  if (overlapsMount(admin, "Git registration")) return keep("Git registration overlaps a mount point");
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
  // Even read-only index commands can freshen a split index's backing file.
  // An old shared file is conservatively enough to keep this candidate.
  if (readdirSync(admin).some((name) => name.startsWith("sharedindex."))) {
    return keep("Git registration has a shared index");
  }
  // HEAD can be landed while an unshared ref is the only name for other
  // work. Git deletes these refs along with this worktree's registration.
  const privateRefs = git(path, ["for-each-ref", "--count=1", "--format=%(refname)",
    "refs/worktree/", "refs/bisect/", "refs/rewritten/"]);
  if (privateRefs.stdout.length) return keep("has worktree-private refs");
  const refDir = join(admin, "refs");
  if (onDisk(refDir)) {
    const pending = [refDir];
    while (pending.length) {
      const dir = pending.pop()!;
      if (!onDisk(dir)?.isDirectory()) return keep("has worktree-private ref storage");
      for (const entry of readdirSync(dir, { withFileTypes: true })) {
        if (!entry.isDirectory()) return keep("has worktree-private ref storage");
        pending.push(join(dir, entry.name));
      }
    }
  }
  const status = checkStatus(path);
  if ("keep" in status) return status;
  const head = gitLine(path, "rev-parse", "--verify", "HEAD^{commit}");
  if (head !== current.head) return keep("checkout HEAD changed");
  const mainRef = "refs/heads/main";
  const main = gitLine(primary, "show-ref", "--verify", "--hash", mainRef);
  const durableRef = durableRefCheck(commonDir, head.length);
  if (gitLine(primary, "rev-parse", "--show-ref-format") !== "files" ||
      realpathSync(commonDir) !== commonDir || !durableRef(mainRef, main)) {
    return keep("local main is not backed by a durable branch ref");
  }
  if (!localBranchesAreDurable(primary, durableRef)) {
    return keep("local branch may depend on a worktree registration");
  }
  if (!landed(primary, main, head, durableRef)) {
    return keep("HEAD is not reachable from local main or fully patch-equivalent");
  }
  // The registration also owns detached HEAD recovery history. Never remove
  // the last local recovery name merely because the current HEAD is landed.
  // The porcelain reflog shows only the new ID. The old ID of the oldest
  // retained row may have no other name. Inspect the files backend directly;
  // unknown backends, unexpected paths, or incomplete rows are inconclusive.
  const unknownRecovery = () => keep("could not establish worktree-local recovery history");
  if (gitLine(path, "rev-parse", "--show-ref-format") !== "files") return unknownRecovery();
  const recovery = new Set<string>();
  const logDir = join(admin, "logs");
  const dirInfo = onDisk(logDir);
  if (dirInfo && (!dirInfo.isDirectory() || realpathSync(logDir) !== logDir)) return unknownRecovery();
  if (dirInfo && readdirSync(logDir).some((name) => name !== "HEAD")) {
    return keep("Git registration contains additional local state");
  }
  const logPath = join(logDir, "HEAD");
  const logInfo = dirInfo && onDisk(logPath);
  if (logInfo) {
    if (!logInfo.isFile() || logInfo.size > 4n * 1024n * 1024n) return unknownRecovery();
    const rows = text(readFileSync(logPath)).split("\n");
    if (rows.pop() !== "") return unknownRecovery();
    for (const row of rows) {
      const [old, next, rest] = row.split(" ", 3);
      if (!rest) return unknownRecovery();
      for (const id of [old, next]) {
        if (id.length !== head.length || !/^[0-9a-f]+$/.test(id)) return unknownRecovery();
        if (!/^0+$/.test(id)) recovery.add(id);
      }
      if (recovery.size > 256) return unknownRecovery();
    }
  }
  if (onDisk(join(admin, "ORIG_HEAD"))) recovery.add(gitLine(path, "rev-parse", "--verify", "ORIG_HEAD^{commit}"));
  recovery.delete(head);
  for (const commit of recovery) {
    if (!/^(?:[0-9a-f]{40}|[0-9a-f]{64})$/.test(commit)) return keep("could not establish worktree-local recovery history");
    if (git(primary, ["merge-base", "--is-ancestor", commit, main], { allowed: [0, 1] }).exitCode === 1) {
      return keep("has worktree-local recovery history not reachable from local main");
    }
  }
  // Removal deletes this registration, not just its checkout. Preserve
  // FETCH_HEAD and any other state we do not explicitly know how to assess.
  const understoodAdminEntries = new Set(["HEAD", "ORIG_HEAD", "commondir", "gitdir", "index", "logs", "refs"]);
  if (readdirSync(admin).some((name) => !understoodAdminEntries.has(name))) {
    return keep("Git registration contains additional local state");
  }
  return { ...status, directories: new Set([...contents.directories, ...adminContents.directories]) };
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

async function assess(primary: string, root: string, tree: Worktree, inventory: () => Worktree[]) {
  let result: ReturnType<typeof eligible>;
  try {
    result = eligible(primary, root, tree, inventory());
  } catch (error) {
    return keep(`could not confirm worktree safety: ${errorDetail(error)}`);
  }
  if ("keep" in result) return result;
  try {
    const reason = await checkCwd(result.directories);
    return reason ? keep(reason) : { removal: result.removal };
  } catch (error) {
    return keep(`could not confirm cwd safety: ${errorDetail(error)}`);
  }
}

async function run(dryRun: boolean) {
  const unqualified = "mount and cwd inspection are only qualified on Apple Silicon macOS";
  if (!qualifiedHost && !dryRun) throw new Error(`removal disabled: ${unqualified}`);
  const trees = registrations(process.cwd());
  const [first, ...linked] = trees;
  if (first.bare) throw new Error("requires a primary checkout");
  const primary = realpathSync(first.path);
  const root = join(primary, ".worktrees");
  let removed = 0, wouldRemove = 0, kept = 0, failed = 0;
  for (const tree of linked) {
    const label = JSON.stringify(tree.path);
    const initial = !below(root, tree.path) ? keep("outside the primary .worktrees/")
      : !qualifiedHost ? keep(unqualified) : await assess(primary, root, tree, () => trees);
    // Both eligibility and the use of force must come from this candidate's
    // fresh checks, which are still not atomic with removal.
    const decision = dryRun || "keep" in initial ? initial
      : await assess(primary, root, tree, () => registrations(primary));
    if ("keep" in decision) {
      console.log(`keep ${label}: ${decision.keep}`);
      kept++;
    } else if (dryRun) {
      console.log(`would remove ${label}: landed and no protected data or cwd found`);
      wouldRemove++;
    } else {
      try {
        const force = decision.removal === "force" ? ["--force"] : [];
        git(primary, ["worktree", "remove", ...force, "--", tree.path]);
        console.log(`removed ${label}: landed and no protected data or cwd found`);
        removed++;
      } catch (error) {
        console.error(`unable to remove ${label}: ${errorDetail(error)}`);
        failed++;
      }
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
    console.error(`prune-worktrees: ${errorDetail(error)}`);
    process.exitCode = 1;
  }
}
