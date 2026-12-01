import { expect, test } from "bun:test";
import { copyFileSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readlinkSync,
  readdirSync, realpathSync, renameSync, rmSync, symlinkSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { overlappingMount, qualifiedHost } from "./prune-worktree-mounts";

function put(path: string, contents = "fixture\n") {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, contents);
}

function snapshot(root: string) {
  function walk(dir: string): unknown[] {
    return readdirSync(dir).sort().map((name) => {
      const path = join(dir, name);
      const st = lstatSync(path, { bigint: true });
      return [name, st.mode, st.ino, st.mtimeNs, st.ctimeNs,
        st.isDirectory() ? walk(path) : st.isSymbolicLink() ? readlinkSync(path) : new Bun.CryptoHasher("sha256").update(readFileSync(path)).digest("hex")];
    });
  }
  return walk(root);
}

function fixture() {
  const scratch = mkdtempSync(join(realpathSync(tmpdir()), "npw-"));
  const repo = join(scratch, "primary");
  const root = join(repo, ".worktrees");
  const home = join(scratch, "home");
  mkdirSync(repo);
  mkdirSync(home);
  const env = {
    PATH: process.env.PATH, HOME: home, XDG_CONFIG_HOME: home,
    LC_ALL: "C", GIT_CONFIG_NOSYSTEM: "1", GIT_ALLOW_PROTOCOL: "", GIT_AUTHOR_NAME: "Fixture",
    GIT_AUTHOR_EMAIL: "fixture@example.invalid", GIT_COMMITTER_NAME: "Fixture",
    GIT_COMMITTER_EMAIL: "fixture@example.invalid",
  };
  function cmd(cwd: string, ...args: string[]) {
    const result = Bun.spawnSync(args, { cwd, env, timeout: 45_000 });
    const out = result.stdout.toString();
    if (result.exitCode !== 0) throw new Error(`${args.join(" ")}\n${out}${result.stderr}`);
    return out;
  }
  function git(...args: string[]) {
    return cmd(repo, "git", ...args);
  }
  git("init", "-b", "main");
  const source = dirname(import.meta.dir);
  copyFileSync(join(source, "justfile"), join(repo, "justfile"));
  put(join(repo, "tracked.txt"));
  put(join(repo, ".gitignore"), "/target\n!/target\n/target/*\n!/target/keep.txt\n.worktrees/\n*.log\n");
  mkdirSync(join(repo, "tools"));
  for (const name of ["prune-worktrees.ts", "prune-worktree-mounts.ts"]) {
    copyFileSync(join(import.meta.dir, name), join(repo, "tools", name));
  }
  git("add", ".");
  git("commit", "-m", "Fixture");
  const worktree = (name: string, options = ["--detach"], path = join(root, name)) => {
    git("worktree", "add", ...options, path, "main");
    return path;
  };
  return { scratch, repo, root, env, cmd, git, worktree };
}

test.skipIf(!qualifiedHost)("preview and remove only landed, disposable, inactive worktrees from a linked checkout", async () => {
  const { scratch, repo, env, git, cmd, worktree } = fixture();
  let child: ReturnType<typeof Bun.spawn> | undefined;
  try {
    const disposable = worktree("disposable space", ["-b", "landed"]);
    const ignoredNote = "target/handwritten.txt";
    const draftNote = "plugins/mag/output-drafts/handwritten.txt";
    put(join(disposable, ignoredNote), "handwritten ignored note\n");
    put(join(disposable, draftNote), "handwritten untracked note\n");
    expect(git("-C", disposable, "check-ignore", ignoredNote)).toBe(`${ignoredNote}\n`);
    expect(git("-C", disposable, "status", "--porcelain", "--untracked-files=all", "--", draftNote))
      .toBe(`?? ${draftNote}\n`);
    // Force an index stat refresh to be useful; dry-run must still not write it.
    utimesSync(join(disposable, "tracked.txt"), 1, 1);
    const detached = worktree("detached");
    const staged = worktree("staged");
    put(join(staged, "tracked.txt"), "staged\n");
    git("-C", staged, "add", "tracked.txt");
    const unstaged = worktree("unstaged");
    put(join(unstaged, "tracked.txt"), "unstaged\n");
    const hidden = worktree("index-hidden");
    git("-C", hidden, "update-index", "--assume-unchanged", "tracked.txt");
    put(join(hidden, "tracked.txt"), "changed\n");
    const untracked = worktree("untracked");
    put(join(untracked, "target/keep.txt"));
    const ignored = worktree("ignored");
    put(join(ignored, "plugins/mag/output-drafts-neighbor/handwritten.log"));
    const untrackedNeighbor = worktree("untracked-neighbor");
    put(join(untrackedNeighbor, "plugins/mag/output-drafts-neighbor/handwritten.txt"));
    const ignoredDraft = worktree("ignored-draft");
    put(join(ignoredDraft, "plugins/mag/output-drafts/handwritten.log"));
    const unlanded = worktree("unlanded");
    git("-C", unlanded, "commit", "--allow-empty", "-m", "Unlanded");
    const outside = worktree("outside", ["--detach"], join(scratch, "outside"));
    const lookalike = worktree("lookalike", ["--detach"], join(repo, ".worktrees-old", "sibling"));
    const locked = worktree("locked", ["--detach", "--lock"]);
    const nested = worktree("nested");
    cmd(nested, "git", "init", join(nested, "target/hidden-repo"));
    const parent = worktree("parent");
    const descendant = worktree("descendant", ["--detach"], join(parent, "child"));
    const active = worktree("active");
    const cwd = join(active, "target/debug/subdir");
    mkdirSync(cwd, { recursive: true });
    child = Bun.spawn(["sh", "-c", "printf 'ready\\n'; read release"], {
      env, cwd, stdin: "pipe", stdout: "pipe", stderr: "inherit",
    });
    const ready = (child.stdout as ReadableStream<Uint8Array>).getReader();
    try {
      expect(new TextDecoder().decode((await ready.read()).value)).toBe("ready\n");
    } finally {
      ready.releaseLock();
    }

    const stale = worktree("unrelated-stale", ["--detach"], join(scratch, "unrelated-stale"));
    const staleAdmin = git("-C", stale, "rev-parse", "--absolute-git-dir").trim();
    rmSync(stale, { recursive: true });
    // A malformed registration can be prunable even with --expire=never.
    const malformed = worktree("malformed");
    const malformedAdmin = git("-C", malformed, "rev-parse", "--absolute-git-dir").trim();
    rmSync(malformed, { recursive: true });
    rmSync(join(malformedAdmin, "gitdir"));
    const before = snapshot(scratch);
    const preview = cmd(outside, "just", "prune-worktrees", "--dry-run");
    expect(snapshot(scratch)).toEqual(before);
    expect(preview).toContain("removed=0 would-remove=2 kept=16 failed=0");
    for (const path of [disposable, detached]) {
      expect(preview).toContain(`would remove ${JSON.stringify(path)}: `);
    }
    for (const [path, reason] of [
      [staged, "staged or unstaged"], [unstaged, "staged or unstaged"], [hidden, "flags that can hide"],
      [untracked, "other untracked"], [untrackedNeighbor, "other untracked"],
      [ignored, "other ignored"], [ignoredDraft, "other ignored"], [unlanded, "not reachable from local main"],
      [active, "process has cwd inside"], [outside, "outside the primary"], [lookalike, "outside the primary"],
      [locked, "locked"], [nested, "nested Git"], [parent, "nested registered"], [descendant, "nested registered"],
    ]) {
      const line = preview.split("\n").find((line) => line.startsWith(`keep ${JSON.stringify(path)}: `));
      expect(line).toContain(reason);
    }

    const output = cmd(outside, "just", "prune-worktrees");
    expect(output).toContain("removed=2 would-remove=0 kept=16 failed=0");
    expect(output).toContain("skipped registration prune");
    for (const path of [disposable, detached]) expect(existsSync(path)).toBe(false);
    for (const path of [staged, unstaged, hidden, untracked, ignored, untrackedNeighbor, ignoredDraft,
      unlanded, outside, lookalike,
      locked, nested, parent, descendant, active, staleAdmin, malformedAdmin]) expect(existsSync(path)).toBe(true);
    expect(git("show-ref", "--verify", "refs/heads/landed")).toContain("refs/heads/landed");
    expect(git("worktree", "list", "--porcelain")).not.toContain(disposable);
    expect(git("worktree", "list", "--porcelain")).not.toContain(detached);
  } finally {
    child?.kill();
    await child?.exited;
    rmSync(scratch, { recursive: true, force: true });
  }
});

test.skipIf(!qualifiedHost)("normal cleanup leaves branches and can finish registration pruning", () => {
  const { scratch, repo, cmd, git, worktree } = fixture();
  try {
    const landed = worktree("landed", ["-b", "landed"]);
    const admin = git("-C", landed, "rev-parse", "--absolute-git-dir").trim();
    const output = cmd(repo, "just", "prune-worktrees");
    expect(output).toContain("removed=1 would-remove=0 kept=0 failed=0");
    expect(output).not.toContain("skipped registration prune");
    expect(existsSync(landed)).toBe(false);
    expect(existsSync(admin)).toBe(false);
    expect(git("show-ref", "--verify", "refs/heads/landed")).toContain("refs/heads/landed");
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});

test("mount paths block the root, ancestors, and descendants even on one device", () => {
  const path = "/checkout/.worktrees/landed";
  const identity = (entry: string) => `1:${entry}`;
  for (const mount of ["/checkout", "/checkout/.worktrees", path, `${path}/target/foreign (data)\nstore`]) {
    expect(overlappingMount(path, ["/", mount], identity)).toBe(mount);
  }
  expect(overlappingMount(path, ["/", `${path}-other`], identity)).toBeUndefined();
  expect(() => overlappingMount(path, ["/checkout"], identity)).toThrow("inconclusive mount paths");
  expect(() => overlappingMount(path, ["/", "/truncated/../entry"], identity)).toThrow("inconclusive mount paths");
});

test("mount aliases cannot hide ancestor or descendant overlap", () => {
  const path = "/Users/dev/.worktrees/landed";
  const alias = "/System/Volumes/Data";
  const identity = (entry: string) => entry.replace(/^\/System\/Volumes\/Data(?=\/Users)/, "");
  expect(overlappingMount(path, ["/", `${alias}/Users`], identity)).toBe(`${alias}/Users`);
  expect(overlappingMount(path, ["/", `${alias}${path}/target/data`], identity)).toBe(`${alias}${path}/target/data`);
});

test.skipIf(!qualifiedHost)("an injected mount table and a failed mount inspection both prevent removal", () => {
  const { scratch, repo, env, cmd, worktree } = fixture();
  try {
    const path = worktree("landed");
    const descendant = join(path, "target", "foreign data");
    mkdirSync(descendant, { recursive: true });
    const helper = join(repo, "tools/prune-worktree-mounts.ts");
    const original = readFileSync(helper, "utf8");
    for (const mount of [dirname(path), path, descendant]) {
      put(helper, original.replace("overlappingMount(path, mountPaths())",
        `overlappingMount(path, ${JSON.stringify(["/", mount])})`));
      const before = snapshot(scratch);
      expect(cmd(repo, "just", "prune-worktrees")).toContain("worktree overlaps a mount point");
      expect(snapshot(scratch)).toEqual(before);
    }
    put(helper, original.replace("overlappingMount(path, mountPaths())", "overlappingMount(path, [])"));
    const before = snapshot(scratch);
    const failed = Bun.spawnSync(["just", "prune-worktrees"], { cwd: repo, env, timeout: 45_000 });
    expect(failed.exitCode).toBe(1);
    expect(failed.stderr.toString()).toContain("could not establish mount boundaries");
    expect(snapshot(scratch)).toEqual(before);
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});

test.skipIf(!qualifiedHost)("a mount inside the actual registration blocks both preview and removal", () => {
  const { scratch, repo, git, cmd, worktree } = fixture();
  try {
    // The same basename is already registered elsewhere, so Git allocates a different ID.
    const outside = worktree("landed", ["--detach"], join(scratch, "landed"));
    const path = worktree("landed");
    const admin = git("-C", path, "rev-parse", "--absolute-git-dir").trim();
    expect(admin).not.toBe(join(repo, ".git/worktrees/landed"));
    const mount = join(admin, "foreign", "nested data");
    put(join(mount, "preserve.txt"));
    expect(overlappingMount(path, ["/", mount])).toBeUndefined();
    const helper = join(repo, "tools/prune-worktree-mounts.ts");
    put(helper, readFileSync(helper, "utf8").replace("overlappingMount(path, mountPaths())",
      `overlappingMount(path, ${JSON.stringify(["/", mount])})`));
    const before = snapshot(scratch);
    for (const args of [["--dry-run"], []]) {
      const output = cmd(repo, "just", "prune-worktrees", ...args);
      expect(output).toContain(`keep ${JSON.stringify(path)}: Git registration overlaps a mount point`);
      expect(output).toContain("removed=0 would-remove=0 kept=2 failed=0");
      expect(snapshot(scratch)).toEqual(before);
    }
    expect(existsSync(outside)).toBe(true);
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});

test.skipIf(!qualifiedHost)("keep a checkout whose registration is aliased or outside common worktrees", () => {
  const { scratch, repo, git, cmd, worktree } = fixture();
  try {
    const path = worktree("landed");
    const admin = git("-C", path, "rev-parse", "--absolute-git-dir").trim();
    const relocated = join(repo, ".git", "relocated-registration");
    renameSync(admin, relocated);
    symlinkSync(relocated, admin, "dir");
    // Leave the registered entry at the original name. Try pointing the
    // checkout at that symlink and at the relocated directory itself.
    for (const gitdir of [admin, relocated]) {
      put(join(path, ".git"), `gitdir: ${gitdir}\n`);
      const before = snapshot(scratch);
      for (const args of [["--dry-run"], []]) {
        const output = cmd(repo, "just", "prune-worktrees", ...args);
        expect(output).toContain(`keep ${JSON.stringify(path)}: Git registration path is not a canonical entry`);
        expect(output).toContain("removed=0 would-remove=0 kept=1 failed=0");
        expect(snapshot(scratch)).toEqual(before);
      }
    }
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});

test("Linux refuses destructive cleanup and keeps preview read-only", () => {
  const { scratch, repo, env, worktree } = fixture();
  try {
    const path = worktree("landed");
    // Use real Linux when available, otherwise simulate the OS signal in the scratch CLI.
    const entry = join(repo, "tools/prune-worktrees.ts");
    const simulateLinux = join(scratch, "linux.ts");
    put(simulateLinux, 'Object.defineProperty(process, "platform", { value: "linux" });');
    const preload = process.platform === "linux" ? [] : ["--preload", simulateLinux];
    const invoke = (...args: string[]) => Bun.spawnSync([process.execPath, "--no-env-file", ...preload, entry, ...args], {
      cwd: repo, env: { ...env, BUN_RUNTIME_TRANSPILER_CACHE_PATH: "0" }, timeout: 45_000,
    });
    const before = snapshot(scratch);
    const removal = invoke();
    expect(removal.exitCode).toBe(1);
    expect(removal.stderr.toString()).toContain("removal disabled");
    const preview = invoke("--dry-run");
    expect(preview.exitCode).toBe(0);
    expect(preview.stdout.toString()).toContain(`keep ${JSON.stringify(path)}: mount and cwd inspection`);
    expect(preview.stdout.toString()).toContain("removed=0 would-remove=0 kept=1 failed=0");
    expect(snapshot(scratch)).toEqual(before);
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});
