// On a repository made for the test. The script looks at the time of files, so everything is made old.
import { afterEach, beforeEach, expect, test } from "bun:test";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

let repo: string;
const tree = (name: string) => join(repo, ".worktrees", name);

function run(cwd: string, ...command: string[]) {
  const child = Bun.spawnSync(command, { cwd });
  if (!child.success) throw new Error(`${command.join(" ")}: ${child.stderr}`);
  return child.stdout.toString();
}
const git = (cwd: string, ...args: string[]) => run(
  cwd, "git", "-c", "user.name=test", "-c", "user.email=test@localhost", "-c", "commit.gpgsign=false",
  "-c", "core.hooksPath=/dev/null", ...args,
);

function commit(cwd: string, file: string) {
  writeFileSync(join(cwd, file), file);
  git(cwd, "add", ".");
  git(cwd, "commit", "-qm", file);
}
function addTree(name: string) {
  git(repo, "worktree", "add", "-q", "-b", name, tree(name));
  for (const folder of ["target/debug", "tmp"]) {
    mkdirSync(join(tree(name), folder), { recursive: true });
    writeFileSync(join(tree(name), folder, "built"), "x".repeat(100_000));
    const locked = join(tree(name), folder, "locked");
    mkdirSync(locked);
    writeFileSync(join(locked, "file"), "");
    chmodSync(locked, 0o500);
  }
}
const makeOld = () => run(repo, "find", repo, "-exec", "touch", "-h", "-t", "202001010000", "{}", "+");
const prune = (...args: string[]) => run(repo, "bun", "--no-env-file", join(import.meta.dir, "prune-worktrees.ts"), ...args);

beforeEach(() => {
  repo = realpathSync(mkdtempSync(join(tmpdir(), "prune-worktrees-")));
  git(repo, "init", "-q", "-b", "main");
  writeFileSync(join(repo, ".gitignore"), "/target\ntmp/\n.worktrees/\n");
  commit(repo, "start");
});
afterEach(() => {
  run(repo, "chmod", "-R", "u+w", repo);
  rmSync(repo, { recursive: true });
});

test("a landed worktree goes and its branch stays, one with other work loses its build output only", () => {
  addTree("picked");
  commit(tree("picked"), "landed");
  addTree("unfinished");
  commit(tree("unfinished"), "work");
  addTree("uncommitted");
  writeFileSync(join(tree("uncommitted"), "note"), "not in Git");
  commit(repo, "something else");
  git(repo, "cherry-pick", "picked");
  makeOld();

  const preview = prune("--dry-run");
  expect(preview).toContain("remove  picked");
  expect(preview).toContain("clean   unfinished");
  expect(preview).toContain("clean   uncommitted");
  expect(existsSync(join(tree("picked"), "target/debug/built"))).toBe(true);
  expect(existsSync(join(tree("unfinished"), "target/debug/built"))).toBe(true);

  prune();
  expect(existsSync(tree("picked"))).toBe(false);
  expect(git(repo, "branch", "--list", "picked")).toContain("picked");
  for (const name of ["unfinished", "uncommitted"]) {
    expect(existsSync(join(tree(name), "target"))).toBe(false);
    expect(existsSync(join(tree(name), "tmp"))).toBe(false);
  }
  expect(existsSync(join(tree("unfinished"), "work"))).toBe(true);
  expect(existsSync(join(tree("uncommitted"), "note"))).toBe(true);
});

test("a worktree in use stays as it is", async () => {
  addTree("open");
  addTree("fresh");
  makeOld();
  writeFileSync(join(tree("fresh"), "start"), "changed just now");
  const user = Bun.spawn(["sleep", "60"], { cwd: join(tree("open"), "tmp") });
  try {
    const said = prune();
    expect(said).toContain("keep    open: a program has it open");
    expect(said).toContain("keep    fresh: something in it changed within a day");
  } finally {
    user.kill();
    await user.exited;
  }
  for (const name of ["open", "fresh"]) expect(existsSync(join(tree(name), "target/debug/built"))).toBe(true);
});

test("one that was given up goes by name, unless something in it would be lost", () => {
  for (const name of ["given-up", "uncommitted", "on-no-branch", "not-named"]) {
    addTree(name);
    commit(tree(name), name);
  }
  writeFileSync(join(tree("uncommitted"), "note"), "not in Git");
  git(tree("on-no-branch"), "checkout", "-q", "--detach");
  makeOld();

  prune("given-up", "uncommitted", "on-no-branch");
  expect(existsSync(tree("given-up"))).toBe(false);
  expect(git(repo, "log", "--format=%s", "given-up")).toContain("given-up");
  for (const name of ["uncommitted", "on-no-branch", "not-named"]) {
    expect(existsSync(join(tree(name), "target/debug/built"))).toBe(true);
  }
  expect(() => prune("no-such-worktree")).toThrow("no worktree no-such-worktree");
});
