import { expect, test } from "bun:test";
import { cpSync, copyFileSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readlinkSync,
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

const pidObservation = "const after = await developerPids();";

function replaceObservation(source: string, observation: string, replacement: string) {
  expect(source.split(observation)).toHaveLength(2);
  return source.replace(observation, () => replacement);
}

function patchEntry(repo: string, observation: string, replacement: string) {
  const entry = join(repo, "tools/prune-worktrees.ts");
  put(entry, replaceObservation(readFileSync(entry, "utf8"), observation, replacement));
}

const gitSpawn = "  const result = Bun.spawnSync([";

function fixturePids(repo: string, ...pids: number[]) {
  // Keep the native lsof cwd lookup but use a fixed process inventory. A
  // developer's other processes are not part of this test, and macOS blocks
  // the setuid /bin/ps binary under the offline test sandbox.
  patchEntry(repo, pidObservation,
    `const after = new Set([process.pid, ...${JSON.stringify(pids)}]);`);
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
  function invoke(cwd: string, ...args: string[]) {
    return Bun.spawnSync(args, { cwd, env, timeout: 45_000 });
  }
  function cmd(cwd: string, ...args: string[]) {
    const result = invoke(cwd, ...args);
    const out = result.stdout.toString();
    if (result.exitCode !== 0) throw new Error(`${args.join(" ")}\n${out}${result.stderr}`);
    return out;
  }
  function git(...args: string[]) {
    return cmd(repo, "git", ...args);
  }
  git("init", "-b", "main");
  const source = dirname(import.meta.dir);
  cpSync(join(source, "just"), join(repo, "just"), { recursive: true });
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
  return { scratch, repo, root, env, invoke, cmd, git, worktree };
}

for (const name of ["unset", "unspecified"]) {
  for (const kind of ["clean", "process"]) {
    test.skipIf(!qualifiedHost)(`literal sentinel Git filter ${name}.${kind} cannot execute`, () => {
      const { scratch, repo, git, cmd, worktree } = fixture();
      try {
        const path = worktree("literal-filter");
        fixturePids(repo);
        put(join(path, ".gitattributes"), `tracked.txt filter=${name}\n`);
        utimesSync(join(path, "tracked.txt"), 1, 1);
        const marker = join(scratch, "filter-executed");
        git("config", `filter.${name}.${kind}`, `touch ${JSON.stringify(marker)}; cat`);
        const before = snapshot(scratch);
        for (const args of [["--dry-run"], []]) {
          const output = cmd(repo, "just", "prune-worktrees", ...args);
          expect(output).toContain(`keep ${JSON.stringify(path)}: tracked files may require a Git filter`);
          expect(snapshot(scratch)).toEqual(before);
        }
        expect(existsSync(marker)).toBe(false);
      } finally {
        rmSync(scratch, { recursive: true, force: true });
      }
    });
  }
}

test.skipIf(!qualifiedHost)("preview and live removal keep a split index without freshening its shared file", () => {
  const { scratch, repo, git, cmd, worktree } = fixture();
  try {
    const path = worktree("split-index");
    const admin = git("-C", path, "rev-parse", "--absolute-git-dir").trim();
    git("-C", path, "update-index", "--split-index");
    const [shared, ...others] = readdirSync(admin).filter((name) => name.startsWith("sharedindex."));
    expect(shared).toBeDefined();
    expect(others).toEqual([]);
    utimesSync(join(admin, shared), 1, 1);
    fixturePids(repo);
    const before = snapshot(scratch);
    for (const args of [["--dry-run"], []]) {
      const output = cmd(repo, "just", "prune-worktrees", ...args);
      expect(output).toContain(`keep ${JSON.stringify(path)}: Git registration has a shared index`);
      expect(snapshot(scratch)).toEqual(before);
    }
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});

test.skipIf(!qualifiedHost)("preview and live removal preserve worktree-private refs", () => {
  const { scratch, repo, git, cmd, worktree } = fixture();
  try {
    const path = worktree("private-ref");
    const tree = git("rev-parse", "HEAD^{tree}").trim();
    const saved = git("commit-tree", tree, "-m", "reachable only from a worktree private ref").trim();
    const ref = "refs/worktree/private-bookmark";
    git("-C", path, "update-ref", ref, saved);
    fixturePids(repo);
    const before = snapshot(scratch);
    for (const args of [["--dry-run"], []]) {
      const output = cmd(repo, "just", "prune-worktrees", ...args);
      expect(output).toContain(`keep ${JSON.stringify(path)}: has worktree-private refs`);
      expect(git("-C", path, "rev-parse", "--verify", ref).trim()).toBe(saved);
      expect(snapshot(scratch)).toEqual(before);
    }
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});

test.skipIf(!qualifiedHost)("landed HEAD is kept when a previous unlanded commit is recoverable only locally", () => {
  const { scratch, repo, git, cmd, worktree } = fixture();
  try {
    const path = worktree("local-recovery");
    const landed = git("rev-parse", "refs/heads/main").trim();
    git("-C", path, "commit", "--allow-empty", "-m", "detached unlanded work");
    const saved = git("-C", path, "rev-parse", "HEAD").trim();
    git("-C", path, "reset", "--hard", landed);
    expect(git("-C", path, "rev-parse", "ORIG_HEAD").trim()).toBe(saved);
    fixturePids(repo);
    for (const origHead of [true, false]) {
      if (!origHead) git("-C", path, "update-ref", "-d", "ORIG_HEAD");
      const before = snapshot(scratch);
      for (const args of [["--dry-run"], []]) {
        const output = cmd(repo, "just", "prune-worktrees", ...args);
        expect(output).toContain(`keep ${JSON.stringify(path)}: has worktree-local recovery history not reachable from local main`);
        expect(git("-C", path, "reflog", "show", "--format=%H", "HEAD").split("\n")).toContain(saved);
        expect(snapshot(scratch)).toEqual(before);
      }
    }
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});

test.skipIf(!qualifiedHost)("preserve an unlanded old side of the oldest retained HEAD reflog entry", () => {
  const { scratch, repo, git, cmd, worktree } = fixture();
  try {
    const path = worktree("old-side");
    const landed = git("rev-parse", "refs/heads/main").trim();
    git("-C", path, "commit", "--allow-empty", "-m", "detached unlanded work");
    const saved = git("-C", path, "rev-parse", "HEAD").trim();
    git("-C", path, "reset", "--hard", landed);
    git("-C", path, "update-ref", "-d", "ORIG_HEAD");
    const reflog = join(git("-C", path, "rev-parse", "--absolute-git-dir").trim(), "logs/HEAD");
    const last = readFileSync(reflog, "utf8").trimEnd().split("\n").at(-1)!;
    expect(last.startsWith(`${saved} ${landed} `)).toBe(true);
    put(reflog, `${last}\n`);
    expect(git("-C", path, "reflog", "show", "--format=%H", "HEAD")).not.toContain(saved);
    fixturePids(repo);
    const before = snapshot(scratch);
    for (const args of [["--dry-run"], []]) {
      const output = cmd(repo, "just", "prune-worktrees", ...args);
      expect(output).toContain(`keep ${JSON.stringify(path)}: has worktree-local recovery history not reachable from local main`);
      expect(snapshot(scratch)).toEqual(before);
    }
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});

test.skipIf(!qualifiedHost)("keep FETCH_HEAD recovery from a fetch with no destination ref", () => {
  const { scratch, repo, git, cmd, worktree } = fixture();
  try {
    const path = worktree("fetched");
    const upstream = join(scratch, "upstream");
    mkdirSync(upstream);
    cmd(upstream, "git", "init", "-b", "topic");
    cmd(upstream, "git", "commit", "--allow-empty", "-m", "only in FETCH_HEAD locally");
    const saved = cmd(upstream, "git", "rev-parse", "HEAD").trim();
    cmd(repo, "/usr/bin/env", "GIT_ALLOW_PROTOCOL=file", "git", "-C", path, "fetch", "--no-tags", upstream, "topic");
    expect(git("-C", path, "rev-parse", "FETCH_HEAD").trim()).toBe(saved);
    expect(git("for-each-ref", "--contains", saved)).toBe("");
    fixturePids(repo);
    const before = snapshot(scratch);
    for (const args of [["--dry-run"], []]) {
      const output = cmd(repo, "just", "prune-worktrees", ...args);
      expect(output).toContain(`keep ${JSON.stringify(path)}: Git registration contains additional local state`);
      expect(git("-C", path, "rev-parse", "FETCH_HEAD").trim()).toBe(saved);
      expect(snapshot(scratch)).toEqual(before);
    }
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});

test.skipIf(!qualifiedHost)("keep an in-progress update to a worktree-private ref", () => {
  const { scratch, repo, git, cmd, worktree } = fixture();
  try {
    const path = worktree("new-private-ref");
    const admin = git("-C", path, "rev-parse", "--absolute-git-dir").trim();
    put(join(admin, "refs/worktree/new-ref.lock"), git("rev-parse", "HEAD"));
    expect(git("-C", path, "for-each-ref", "refs/worktree/")).toBe("");
    fixturePids(repo);
    const before = snapshot(scratch);
    for (const args of [["--dry-run"], []]) {
      const output = cmd(repo, "just", "prune-worktrees", ...args);
      expect(output).toContain(`keep ${JSON.stringify(path)}: has worktree-private ref storage`);
      expect(snapshot(scratch)).toEqual(before);
    }
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});

test.skipIf(!qualifiedHost)("keep a clean index that still carries Git resolve-undo records", () => {
  const { scratch, repo, git, cmd, worktree, env } = fixture();
  try {
    const path = worktree("resolve-undo");
    const oid = git("-C", path, "rev-parse", "HEAD:tracked.txt").trim();
    const index = Bun.spawnSync(["git", "-C", path, "update-index", "--index-info"], {
      env, stdin: new TextEncoder().encode(`0 ${"0".repeat(oid.length)}\ttracked.txt\n100644 ${oid} 1\ttracked.txt\n100644 ${oid} 2\ttracked.txt\n100644 ${oid} 3\ttracked.txt\n`),
    });
    expect(index.exitCode).toBe(0);
    git("-C", path, "add", "tracked.txt");
    expect(git("-C", path, "status", "--porcelain")).toBe("");
    expect(git("-C", path, "ls-files", "--resolve-undo")).toContain("tracked.txt");
    fixturePids(repo);
    const before = snapshot(scratch);
    for (const args of [["--dry-run"], []]) {
      const output = cmd(repo, "just", "prune-worktrees", ...args);
      expect(output).toContain(`keep ${JSON.stringify(path)}: index has conflict recovery records`);
      expect(snapshot(scratch)).toEqual(before);
    }
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});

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

    fixturePids(outside, child.pid);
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

    const staleBefore = [staleAdmin, malformedAdmin].map(snapshot);
    const output = cmd(outside, "just", "prune-worktrees");
    expect([staleAdmin, malformedAdmin].map(snapshot)).toEqual(staleBefore);
    expect(output).toContain("removed=2 would-remove=0 kept=16 failed=0");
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

test.skipIf(!qualifiedHost)("only ignored files under root tmp are disposable", () => {
  const { scratch, repo, git, cmd, worktree } = fixture();
  try {
    const disposable = worktree("root-tmp-ignored", ["-b", "root-tmp-disposable"]);
    put(join(disposable, "tmp/nested/scratch.log"));
    const untracked = worktree("root-tmp-untracked");
    put(join(untracked, "tmp/scratch.log"));
    put(join(untracked, "tmp/untracked.txt"));
    const nested = worktree("nested-tmp-ignored");
    put(join(nested, "project/tmp/scratch.log"));
    const lookalike = worktree("tmp-lookalike-ignored");
    put(join(lookalike, "tmp-old/scratch.log"));
    put(join(repo, "tmp/committed.log"), "forced tracked file\n");
    git("add", "-f", "tmp/committed.log");
    git("commit", "-m", "A tracked path in root tmp");
    const tracked = worktree("root-tmp-tracked-clean");
    put(join(tracked, "tmp/scratch.log"));
    expect(git("-C", tracked, "status", "--porcelain", "--untracked-files=all")).toBe("");
    expect(git("-C", disposable, "check-ignore", "tmp/nested/scratch.log")).toBe("tmp/nested/scratch.log\n");
    expect(git("-C", untracked, "status", "--porcelain", "--untracked-files=all")).toBe("?? tmp/untracked.txt\n");
    fixturePids(repo);
    const before = snapshot(scratch);
    const preview = cmd(repo, "just", "prune-worktrees", "--dry-run");
    expect(snapshot(scratch)).toEqual(before);
    expect(preview).toContain(`would remove ${JSON.stringify(disposable)}: `);
    expect(preview).toContain(`keep ${JSON.stringify(untracked)}: has other untracked files`);
    expect(preview).toContain(`keep ${JSON.stringify(tracked)}: has tracked files under root tmp/`);
    for (const path of [nested, lookalike]) {
      expect(preview).toContain(`keep ${JSON.stringify(path)}: has other ignored data`);
    }
    const live = cmd(repo, "just", "prune-worktrees");
    expect(live).toContain("removed=1 would-remove=0");
    expect(existsSync(disposable)).toBe(false);
    expect(git("show-ref", "--verify", "refs/heads/root-tmp-disposable")).toContain("refs/heads/root-tmp-disposable");
    for (const path of [untracked, tracked, nested, lookalike]) expect(existsSync(path)).toBe(true);
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});

test.skipIf(!qualifiedHost)("only candidates with untracked disposable drafts need force", () => {
  const { scratch, repo, cmd, git, worktree } = fixture();
  try {
    const clean = worktree("clean", ["-b", "clean"]);
    const ignored = worktree("ignored-only", ["-b", "ignored-only"]);
    put(join(ignored, "target/handwritten.txt"));
    const drafts = worktree("drafts", ["-b", "drafts"]);
    put(join(drafts, "plugins/mag/output-drafts/handwritten.txt"));
    const paths = [clean, ignored, drafts];
    const admins = paths.map((path) => git("-C", path, "rev-parse", "--absolute-git-dir").trim());
    fixturePids(repo);
    // Observe Git worktree commands in the scratch copy without replacing Git.
    patchEntry(repo, gitSpawn,
      '  if (args[0] === "worktree") console.log("git command: " + JSON.stringify(args));\n' + gitSpawn);
    const refs = git("show-ref");
    const before = snapshot(scratch);
    const preview = cmd(repo, "just", "prune-worktrees", "--dry-run");
    expect(snapshot(scratch)).toEqual(before);
    expect(preview).toContain("removed=0 would-remove=3 kept=0 failed=0");
    const output = cmd(repo, "just", "prune-worktrees");
    expect(output).toContain("removed=3 would-remove=0 kept=0 failed=0");
    const list = 'git command: ["worktree","list","--porcelain","-z"]';
    expect(output.split("\n").filter((line) => line.startsWith("git command: ")).sort()).toEqual([
      list, list, list, list,
      'git command: ' + JSON.stringify(["worktree", "remove", "--", clean]),
      'git command: ' + JSON.stringify(["worktree", "remove", "--", ignored]),
      'git command: ' + JSON.stringify(["worktree", "remove", "--force", "--", drafts]),
    ].sort());
    expect(git("show-ref")).toBe(refs);
    for (const path of [...paths, ...admins]) expect(existsSync(path)).toBe(false);
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});

test.skipIf(!qualifiedHost)("keep a candidate inconclusive only at the live recheck and remove the other", () => {
  const { scratch, repo, cmd, git, worktree } = fixture();
  try {
    const recheck = worktree("recheck", ["-b", "recheck"]);
    const landed = worktree("landed", ["-b", "landed"]);
    const admin = git("-C", recheck, "rev-parse", "--absolute-git-dir").trim();
    fixturePids(repo);
    // Fail an actual Git safety query only on the candidate's second pass in a single run.
    patchEntry(repo, "function git(cwd:", "let fixtureQueries = 0;\n\nfunction git(cwd:");
    patchEntry(repo, gitSpawn, `  if (cwd === ${JSON.stringify(recheck)} && args[0] === "ls-files" && args[1] === "-v" && ++fixtureQueries === 2) {
    args.push("--fixture-invalid-option");
  }
${gitSpawn}`);
    const refs = git("show-ref");
    const before = snapshot(scratch);
    const preview = cmd(repo, "just", "prune-worktrees", "--dry-run");
    for (const path of [recheck, landed]) expect(preview).toContain(`would remove ${JSON.stringify(path)}: `);
    expect(preview).toContain("removed=0 would-remove=2 kept=0 failed=0");
    expect(snapshot(scratch)).toEqual(before);

    const keptBefore = [recheck, admin].map(snapshot);
    const output = cmd(repo, "just", "prune-worktrees");
    expect(output).toContain(`keep ${JSON.stringify(recheck)}: could not confirm worktree safety: git ls-files failed or warned`);
    expect(output).toContain(`removed ${JSON.stringify(landed)}: `);
    expect(output).toContain("removed=1 would-remove=0 kept=1 failed=0");
    expect([recheck, admin].map(snapshot)).toEqual(keptBefore);
    expect(existsSync(landed)).toBe(false);
    expect(git("show-ref")).toBe(refs);
    const inventory = git("worktree", "list", "--porcelain");
    expect(inventory).toContain(`worktree ${recheck}\n`);
    expect(inventory).not.toContain(`worktree ${landed}\n`);
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});

test.skipIf(!qualifiedHost)("a failed targeted removal still lets the next eligible worktree be removed", () => {
  const { scratch, repo, cmd, git, invoke, worktree } = fixture();
  try {
    const paths = [worktree("one", ["-b", "one"]), worktree("two", ["-b", "two"])];
    fixturePids(repo);
    const refs = git("show-ref");
    const inventory = git("worktree", "list", "--porcelain");
    // Select the first candidate in Git's order, independent of filesystem order.
    const [blocked, later] = paths.sort((a, b) => inventory.indexOf(`worktree ${a}\n`) - inventory.indexOf(`worktree ${b}\n`));
    const preview = cmd(repo, "just", "prune-worktrees", "--dry-run");
    expect(preview).toContain("removed=0 would-remove=2 kept=0 failed=0");
    // Lock it after the final safety check, so real Git rejects the actual remove.
    patchEntry(repo, gitSpawn, `  if (args[0] === "worktree" && args[1] === "remove" && args.at(-1) === ${JSON.stringify(blocked)}) {
    console.log("blocked attempt: " + JSON.stringify(args));
    if (!args.includes("--force")) git(cwd, ["worktree", "lock", "--", args.at(-1)!]);
  }
${gitSpawn}`);
    const blockedBefore = snapshot(blocked);
    const result = invoke(repo, "just", "prune-worktrees");
    expect(result.exitCode).toBe(1);
    expect(result.stderr.toString()).toContain(`unable to remove ${JSON.stringify(blocked)}: git worktree remove failed or warned`);
    expect(result.stdout.toString()).toContain(`removed ${JSON.stringify(later)}: `);
    expect(result.stdout.toString()).toContain("removed=1 would-remove=0 kept=0 failed=1");
    expect(result.stdout.toString().split("\n").filter((line) => line.startsWith("blocked attempt: "))).toEqual([
      "blocked attempt: " + JSON.stringify(["worktree", "remove", "--", blocked]),
    ]);
    expect(snapshot(blocked)).toEqual(blockedBefore);
    expect(existsSync(later)).toBe(false);
    expect(git("show-ref")).toBe(refs);
    const after = git("worktree", "list", "--porcelain");
    expect(after).toContain(`worktree ${blocked}\n`);
    expect(after).toContain("\nlocked\n");
    expect(after).not.toContain(`worktree ${later}\n`);
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});

test.skipIf(!qualifiedHost)("failure to establish the initial inventory is fatal", () => {
  const { scratch, repo, invoke, worktree } = fixture();
  try {
    worktree("landed", ["-b", "landed"]);
    patchEntry(repo, gitSpawn, `  if (args[0] === "worktree" && args[1] === "list") args.push("--fixture-invalid-option");
${gitSpawn}`);
    const before = snapshot(scratch);
    for (const args of [["--dry-run"], []]) {
      const result = invoke(repo, "just", "prune-worktrees", ...args);
      expect(result.exitCode).toBe(1);
      expect(result.stderr.toString()).toContain("prune-worktrees: git worktree list failed or warned");
      expect(result.stdout.toString()).toBe("");
      expect(snapshot(scratch)).toEqual(before);
    }
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});

test.skipIf(!qualifiedHost)("one failed live inventory refresh keeps only that candidate", () => {
  const { scratch, repo, git, invoke, cmd, worktree } = fixture();
  try {
    const paths = [worktree("one", ["-b", "one"]), worktree("two", ["-b", "two"])];
    const registrations = () => git("worktree", "list", "--porcelain", "-z").split("\0\0");
    const initial = registrations();
    const blockFor = (path: string) => initial.find((block) => block.startsWith(`worktree ${path}\0`))!;
    // Git's order, not creation order, determines which candidate sees the failure.
    const [kept, later] = paths.sort((a, b) => initial.indexOf(blockFor(a)) - initial.indexOf(blockFor(b)));
    const admin = (path: string) => git("-C", path, "rev-parse", "--absolute-git-dir").trim();
    const keptAdmin = admin(kept), laterAdmin = admin(later);
    fixturePids(repo);
    patchEntry(repo, "function git(cwd:", "let fixtureInventories = 0;\n\nfunction git(cwd:");
    patchEntry(repo, gitSpawn, `  if (args[0] === "worktree" && args[1] === "list") {
    console.log("inventory query " + ++fixtureInventories);
    if (fixtureInventories === 2) args.push("--fixture-invalid-option");
  }
${gitSpawn}`);
    const refs = git("show-ref");
    const before = snapshot(scratch);
    const preview = cmd(repo, "just", "prune-worktrees", "--dry-run");
    const queries = (out: string) => out.split("\n").filter((line) => line.startsWith("inventory query "));
    expect(queries(preview)).toEqual(["inventory query 1"]);
    for (const path of paths) expect(preview).toContain(`would remove ${JSON.stringify(path)}: `);
    expect(preview).toContain("removed=0 would-remove=2 kept=0 failed=0");
    expect(snapshot(scratch)).toEqual(before);

    const keptBefore = [kept, keptAdmin].map(snapshot);
    const result = invoke(repo, "just", "prune-worktrees");
    expect(result.exitCode).toBe(0);
    expect(result.stderr.toString()).toBe("");
    const output = result.stdout.toString();
    expect(queries(output)).toEqual(["inventory query 1", "inventory query 2", "inventory query 3"]);
    expect(output).toContain(`inventory query 2\nkeep ${JSON.stringify(kept)}: could not confirm worktree safety: git worktree list failed or warned\ninventory query 3\nremoved ${JSON.stringify(later)}: `);
    expect(output).toContain("removed=1 would-remove=0 kept=1 failed=0");
    expect([kept, keptAdmin].map(snapshot)).toEqual(keptBefore);
    expect(existsSync(later)).toBe(false);
    expect(existsSync(laterAdmin)).toBe(false);
    expect(registrations()).toEqual(initial.filter((block) => block !== blockFor(later)));
    expect(git("show-ref")).toBe(refs);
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

test.skipIf(!qualifiedHost)("an injected mount table prevents removal", () => {
  const { scratch, repo, cmd, worktree } = fixture();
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
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});

test.skipIf(!qualifiedHost)("keep inconclusive candidates and still remove a conclusively eligible worktree", () => {
  const { scratch, repo, git, cmd, worktree } = fixture();
  try {
    const cwd = worktree("a-cwd", ["-b", "keep-cwd"]);
    const mount = worktree("b-mount", ["-b", "keep-mount"]);
    const corrupt = worktree("c-index", ["-b", "keep-index"]);
    const dirty = worktree("d-dirty", ["-b", "keep-dirty"]);
    const outside = worktree("e-outside", ["--detach"], join(scratch, "outside"));
    const landed = worktree("z-landed", ["-b", "landed"]);
    put(join(dirty, "tracked.txt"), "real changes\n");
    put(git("-C", corrupt, "rev-parse", "--path-format=absolute", "--git-path", "index").trimEnd(), "broken index\n");

    // Model a stable process inventory in the copied fixture only. For one
    // candidate it includes a PID without a cwd observation on every retry.
    const entry = join(repo, "tools/prune-worktrees.ts");
    const entrySource = readFileSync(entry, "utf8");
    const withCwds = replaceObservation(entrySource, "const cwdOf = macCwds();",
      "const cwdOf = new Map([[process.pid, selfCwd]]);");
    put(entry, replaceObservation(withCwds, pidObservation, `const after = new Set([process.pid]);
    if (directories.has(directoryKey(statSync(${JSON.stringify(cwd)}, { bigint: true })))) after.add(0);`));
    const helper = join(repo, "tools/prune-worktree-mounts.ts");
    const mountCheck = "overlappingMount(path, mountPaths())";
    const helperSource = readFileSync(helper, "utf8");
    expect(helperSource).toContain(mountCheck);
    put(helper, helperSource.replace(mountCheck,
      'overlappingMount(path, path === ' + JSON.stringify(mount) + ' ? [] : mountPaths())'));

    const refs = git("show-ref");
    const kept = [cwd, mount, corrupt, dirty, outside];
    const keptBefore = kept.map(snapshot);
    const before = snapshot(scratch);
    const preview = cmd(repo, "just", "prune-worktrees", "--dry-run");
    expect(preview).toContain('would remove ' + JSON.stringify(landed) + ': ');
    expect(preview).toContain("removed=0 would-remove=1 kept=5 failed=0");
    expect(snapshot(scratch)).toEqual(before);

    const output = cmd(repo, "just", "prune-worktrees");
    const keepLines = (out: string) => out.split("\n").filter((line) => line.startsWith("keep "));
    expect(keepLines(output)).toEqual(keepLines(preview));
    for (const [path, reason] of [
      [cwd, "could not confirm cwd safety: could not establish cwd for all developer processes"],
      [mount, "could not confirm worktree safety: could not establish mount boundaries for worktree"],
      [corrupt, "could not confirm worktree safety: git ls-files failed or warned"],
      [dirty, "has staged or unstaged tracked changes"],
      [outside, "outside the primary .worktrees/"],
    ]) {
      expect(keepLines(output)).toContain('keep ' + JSON.stringify(path) + ': ' + reason);
    }
    expect(output).toContain('removed ' + JSON.stringify(landed) + ': ');
    expect(output).toContain("removed=1 would-remove=0 kept=5 failed=0");
    expect(existsSync(landed)).toBe(false);
    expect(kept.map(snapshot)).toEqual(keptBefore);
    expect(git("show-ref")).toBe(refs);
    const inventory = git("worktree", "list", "--porcelain");
    expect(inventory).not.toContain('worktree ' + landed + '\n');
    for (const path of kept) expect(inventory).toContain('worktree ' + path + '\n');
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

test.skipIf(!qualifiedHost)("prune a restacked patch-equivalent branch but keep unmatched and omitted commits", () => {
  const { scratch, repo, root, git, cmd } = fixture();
  try {
    const base = git("rev-parse", "HEAD").trim();
    const commit = (name: string) => {
      put(join(repo, `${name}.txt`), `${name}\n`);
      git("add", `${name}.txt`);
      git("commit", "-m", name);
      return git("rev-parse", "HEAD").trim();
    };
    git("switch", "-c", "original");
    const first = commit("one");
    const second = commit("two");
    git("switch", "-c", "unmatched");
    const unmatched = commit("unique");
    git("switch", "-c", "has-merge", "original");
    git("switch", "-c", "side", base);
    const side = commit("side");
    git("switch", "has-merge");
    git("merge", "--no-ff", "side", "-m", "branch-only merge");
    const merge = git("rev-parse", "HEAD").trim();
    git("switch", "main");
    commit("main-only");
    git("cherry-pick", first, second, side);
    const tip = git("rev-parse", "HEAD").trim();
    expect(tip).not.toBe(second);
    expect(git("cherry", "main", "original").trim().split("\n")).toEqual([`- ${first}`, `- ${second}`]);
    expect(git("cherry", "main", "unmatched")).toContain(`+ ${unmatched}`);
    expect(git("cherry", "main", "has-merge")).not.toContain(merge);
    expect(git("rev-list", "has-merge", "^main")).toContain(merge);
    const detachedHead = git("commit-tree", git("rev-parse", `${second}^{tree}`).trim(), "-p", first,
      "-m", "equivalent but with no branch retaining this exact commit").trim();
    expect(git("cherry", "main", detachedHead)).toContain(`- ${detachedHead}`);
    expect(git("branch", "--contains", detachedHead).trim()).toBe("");
    const detached = join(root, "unnamed-equivalent");
    git("pack-refs", "--all");
    expect(existsSync(join(repo, ".git/refs/heads/original"))).toBe(false);
    git("worktree", "add", "--detach", detached, detachedHead);
    // These are refs/heads names, but only the direct original branch can
    // survive removal of the checkout that supplied the detached target.
    const alias = "refs/heads/only-detached-alias";
    git("symbolic-ref", alias, "worktrees/unnamed-equivalent/HEAD");
    git("symbolic-ref", "refs/heads/aaa-original-alias", "refs/heads/original");
    expect(git("for-each-ref", "--contains", detachedHead, "--format=%(refname)%09%(symref)", "refs/heads/").trim())
      .toBe(`${alias}\tworktrees/unnamed-equivalent/HEAD`);
    const link = "refs/heads/filesystem-detached-alias";
    const admin = git("-C", detached, "rev-parse", "--absolute-git-dir").trim();
    symlinkSync(join(admin, "HEAD"), join(repo, ".git", link));
    expect(git("for-each-ref", "--contains", detachedHead, "--format=%(refname)|%(symref)", link).trim())
      .toBe(`${link}|`);
    expect(git("rev-parse", link).trim()).toBe(detachedHead);
    fixturePids(repo);
    const unsafe = snapshot(scratch);
    for (const args of [["--dry-run"], []]) {
      const guarded = cmd(repo, "just", "prune-worktrees", ...args);
      expect(guarded).toContain(`keep ${JSON.stringify(detached)}: local branch may depend on a worktree registration`);
      expect(guarded).toContain("removed=0 would-remove=0 kept=1 failed=0");
      expect(git("rev-parse", alias).trim()).toBe(detachedHead);
      expect(git("rev-parse", link).trim()).toBe(detachedHead);
      expect(snapshot(scratch)).toEqual(unsafe);
    }
    // Remove only the injected unsafe aliases, then test branch-preserving
    // prune for the equivalent packed branch in an otherwise normal repo.
    rmSync(join(repo, ".git", alias));
    rmSync(join(repo, ".git", link));
    const good = join(root, "restacked");
    const bad = join(root, "unmatched");
    const omitted = join(root, "has-merge");
    git("worktree", "add", good, "original");
    git("worktree", "add", bad, "unmatched");
    git("worktree", "add", omitted, "has-merge");
    const before = snapshot(scratch);
    const preview = cmd(repo, "just", "prune-worktrees", "--dry-run");
    expect(preview).toContain(`would remove ${JSON.stringify(good)}:`);
    expect(preview).toContain(`keep ${JSON.stringify(bad)}: HEAD is not reachable from local main or fully patch-equivalent`);
    expect(preview).toContain(`keep ${JSON.stringify(omitted)}: HEAD is not reachable from local main or fully patch-equivalent`);
    expect(preview).toContain(`keep ${JSON.stringify(detached)}: HEAD is not reachable from local main or fully patch-equivalent`);
    expect(preview).toContain("removed=0 would-remove=1 kept=3 failed=0");
    expect(snapshot(scratch)).toEqual(before);
    const live = cmd(repo, "just", "prune-worktrees");
    expect(live).toContain(`removed ${JSON.stringify(good)}:`);
    expect(live).toContain("removed=1 would-remove=0 kept=3 failed=0");
    expect(existsSync(good)).toBe(false);
    expect(existsSync(bad)).toBe(true);
    expect(existsSync(omitted)).toBe(true);
    expect(existsSync(detached)).toBe(true);
    expect(git("rev-parse", "refs/heads/aaa-original-alias").trim()).toBe(second);
    expect(git("rev-parse", "original").trim()).toBe(second);
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});

test.skipIf(!qualifiedHost)("keep a checkout when main itself aliases its transient administrative HEAD", () => {
  const { scratch, repo, git, cmd, worktree } = fixture();
  try {
    const path = worktree("main-alias-target");
    const saved = git("rev-parse", "refs/heads/main").trim();
    const admin = git("-C", path, "rev-parse", "--absolute-git-dir").trim();
    const ref = join(repo, ".git/refs/heads/main");
    git("switch", "--detach", "main");
    git("update-ref", "-d", "refs/heads/main");
    symlinkSync(join(admin, "HEAD"), ref);
    expect(git("show-ref", "--hash", "refs/heads/main").trim()).toBe(saved);
    expect(git("for-each-ref", "--format=%(symref)", "refs/heads/main").trim()).toBe("");
    fixturePids(repo);
    const before = snapshot(scratch);
    for (const args of [["--dry-run"], []]) {
      const output = cmd(repo, "just", "prune-worktrees", ...args);
      expect(output).toContain(`keep ${JSON.stringify(path)}: local main is not backed by a durable branch ref`);
      expect(output).toContain("removed=0 would-remove=0 kept=1 failed=0");
      expect(git("rev-parse", "refs/heads/main").trim()).toBe(saved);
      expect(snapshot(scratch)).toEqual(before);
    }
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});

test.skipIf(!qualifiedHost)("keep a landed checkout when a non-main branch aliases its administrative HEAD", () => {
  const { scratch, repo, git, cmd, worktree } = fixture();
  try {
    const path = worktree("topic-alias-target");
    const saved = git("rev-parse", "refs/heads/main").trim();
    const ref = "refs/heads/topic";
    const admin = git("-C", path, "rev-parse", "--absolute-git-dir").trim();
    symlinkSync(join(admin, "HEAD"), join(repo, ".git", ref));
    expect(git("show-ref", "--hash", ref).trim()).toBe(saved);
    expect(git("for-each-ref", "--format=%(symref)", ref).trim()).toBe("");
    fixturePids(repo);
    const before = snapshot(scratch);
    for (const args of [["--dry-run"], []]) {
      const output = cmd(repo, "just", "prune-worktrees", ...args);
      expect(output).toContain(`keep ${JSON.stringify(path)}: local branch may depend on a worktree registration`);
      expect(output).toContain("removed=0 would-remove=0 kept=1 failed=0");
      expect(git("show-ref", "--hash", ref).trim()).toBe(saved);
      expect(snapshot(scratch)).toEqual(before);
    }
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});
