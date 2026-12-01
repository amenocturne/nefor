import { expect, test } from "bun:test";
import { copyFileSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync,
  readdirSync, realpathSync, rmSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";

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
        st.isDirectory() ? walk(path) : new Bun.CryptoHasher("sha256").update(readFileSync(path)).digest("hex")];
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
  copyFileSync(join(import.meta.dir, "prune-worktrees.ts"), join(repo, "tools/prune-worktrees.ts"));
  git("add", ".");
  git("commit", "-m", "Fixture");
  const worktree = (name: string, options = ["--detach"], path = join(root, name)) => {
    git("worktree", "add", ...options, path, "main");
    return path;
  };
  return { scratch, repo, root, env, cmd, git, worktree };
}

test("preview and remove only landed, disposable, inactive worktrees from a linked checkout", async () => {
  const { scratch, repo, env, git, cmd, worktree } = fixture();
  let child: ReturnType<typeof Bun.spawn> | undefined;
  try {
    const generated = worktree("generated space", ["-b", "landed"]);
    put(join(generated, "target/debug/known-build"));
    put(join(generated, "plugins/mag/output-drafts/draft.json"));
    // Force an index stat refresh to be useful; dry-run must still not write it.
    utimesSync(join(generated, "tracked.txt"), 1, 1);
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
    put(join(ignored, "user-data.log"));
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
    expect(preview).toContain("removed=0 would-remove=2 kept=14 failed=0");
    for (const [path, reason] of [
      [staged, "staged or unstaged"], [unstaged, "staged or unstaged"], [hidden, "flags that can hide"],
      [untracked, "other untracked"], [ignored, "other ignored"], [unlanded, "not reachable from local main"],
      [active, "process has cwd inside"], [outside, "outside the primary"], [lookalike, "outside the primary"],
      [locked, "locked"], [nested, "nested Git"], [parent, "nested registered"], [descendant, "nested registered"],
    ]) {
      const line = preview.split("\n").find((line) => line.startsWith(`keep ${JSON.stringify(path)}: `));
      expect(line).toContain(reason);
    }

    const output = cmd(outside, "just", "prune-worktrees");
    expect(output).toContain("removed=2 would-remove=0 kept=14 failed=0");
    expect(output).toContain("skipped registration prune");
    for (const path of [generated, detached]) expect(existsSync(path)).toBe(false);
    for (const path of [staged, unstaged, hidden, untracked, ignored, unlanded, outside, lookalike,
      locked, nested, parent, descendant, active, staleAdmin, malformedAdmin]) expect(existsSync(path)).toBe(true);
    expect(git("show-ref", "--verify", "refs/heads/landed")).toContain("refs/heads/landed");
    expect(git("worktree", "list", "--porcelain")).not.toContain(generated);
    expect(git("worktree", "list", "--porcelain")).not.toContain(detached);
  } finally {
    child?.kill();
    await child?.exited;
    rmSync(scratch, { recursive: true, force: true });
  }
});

test("normal cleanup leaves branches and can finish registration pruning", () => {
  const { scratch, repo, cmd, git, worktree } = fixture();
  try {
    const landed = worktree("landed", ["-b", "landed"]);
    const output = cmd(repo, "just", "prune-worktrees");
    expect(output).toContain("removed=1 would-remove=0 kept=0 failed=0");
    expect(output).not.toContain("skipped registration prune");
    expect(existsSync(landed)).toBe(false);
    expect(git("show-ref", "--verify", "refs/heads/landed")).toContain("refs/heads/landed");
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});
