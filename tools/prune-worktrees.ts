// Frees the space that agents' worktrees take. `just prune-worktrees` calls it.
//
//   just prune-worktrees [--dry-run]          for every worktree in .worktrees/ that nobody uses: remove it when
//                                             its work is in main, otherwise delete its build output
//   just prune-worktrees [--dry-run] NAME...  remove these: they were given up
//
// Removing a worktree keeps its branch and commits. What could be lost are uncommitted files, so a worktree
// that has any stays, apart from the ones Git ignores.
import { existsSync, readdirSync, realpathSync, statSync } from "node:fs";
import { basename, dirname, join, resolve } from "node:path";

const day = 24 * 60 * 60 * 1000;
const buildOutput = ["target", "tmp"];

function output(cwd: string, ...command: string[]) {
  const child = Bun.spawnSync(command, { cwd, stderr: "pipe" });
  if (!child.success) throw new Error(`"${command.join(" ")}" failed in ${cwd}: ${child.stderr}`);
  return child.stdout.toString();
}
const lines = (text: string) => text.split(/[\n\0]/).filter(Boolean);

/** Every file that a process of this user has open, and every folder it is in. */
function openPaths() {
  // lsof exits with 1 when it could not look at something, also after it has listed the rest.
  const { stdout } = Bun.spawnSync(["lsof", "-w", "-u", String(process.getuid!()), "-Fn"], { stderr: "ignore" });
  const paths = lines(stdout.toString()).filter(line => line.startsWith("n/")).map(line => line.slice(1));
  if (!paths.length) throw new Error("lsof lists no open files, so nobody knows what is in use");
  return paths;
}

function changedWithinADay(tree: string) {
  const admin = output(tree, "git", "rev-parse", "--absolute-git-dir").trim();
  const listed = (folder: string) => existsSync(folder) ? readdirSync(folder).map(name => join(folder, name)) : [];
  const paths = [
    tree, join(admin, "HEAD"), // Not logs/HEAD: "git gc" rewrites it everywhere.
    ...lines(output(tree, "git", "ls-files", "-z", "-co", "--exclude-standard")).map(path => join(tree, path)),
    ...buildOutput.flatMap(name => [join(tree, name), ...listed(join(tree, name))]),
    ...listed(join(tree, "target/debug")),
  ];
  return paths.some(path => {
    const changed = statSync(path, { throwIfNoEntry: false })?.mtimeMs; // A tracked file can be deleted.
    return changed !== undefined && Date.now() - changed < day;
  });
}

/** Whether main has every commit, as it is or picked. */
const landed = (tree: string) =>
  !output(tree, "git", "rev-list", "--min-parents=2", "main..HEAD") // `git cherry` leaves merges out
  && !output(tree, "git", "cherry", "main", "HEAD").includes("+");

const kilobytes = (paths: string[]) => paths.length
  ? lines(output("/", "du", "-skc", ...paths)).map(line => parseInt(line)).at(-1)! : 0;

const dryRun = Bun.argv.includes("--dry-run");
const names = Bun.argv.slice(2).filter(argument => argument !== "--dry-run");
const primary = realpathSync(dirname(output(process.cwd(), "git", "rev-parse", "--path-format=absolute", "--git-common-dir").trim()));
const folder = join(primary, ".worktrees");
const trees = output(primary, "git", "worktree", "list", "--porcelain").split("\n\n").flatMap(entry => {
  const path = /^worktree (.+)/.exec(entry)?.[1];
  return path && dirname(path) === folder && existsSync(path) ? [{ path, onBranch: /^branch /m.test(entry), locked: /^locked/m.test(entry) }] : [];
});
for (const name of names) {
  if (!trees.some(({ path }) => path === resolve(folder, name))) throw new Error(`no worktree ${name} in ${folder}`);
}

const open = openPaths();
let freed = 0;
for (const { path, onBranch, locked } of trees) {
  if (names.length && !names.includes(basename(path))) continue;
  const kept = (why: string) => console.log(`keep    ${basename(path)}: ${why}`);
  try {
    if (locked) { kept("locked"); continue; }
    if (open.some(each => each === path || each.startsWith(`${path}/`))) { kept("a program has it open"); continue; }
    if (changedWithinADay(path)) { kept("something in it changed within a day"); continue; }

    const uncommitted = lines(output(path, "git", "status", "--porcelain", "--untracked-files=all"));
    const givenUp = names.length > 0;
    const blocker = !onBranch ? "its commits are on no branch"
      : uncommitted.length ? `${uncommitted.length} uncommitted files, such as ${uncommitted[0].slice(3)}`
      : !givenUp && !landed(path) ? "its work isn't in main" : undefined;
    if (givenUp && blocker) { kept(blocker); continue; }

    const goes = blocker ? buildOutput.map(name => join(path, name)).filter(existsSync) : [path];
    const size = kilobytes(goes);
    if (blocker && !size) { kept(`${blocker}; no build output`); continue; }
    // Tests leave folders that nobody may write to, and what is in those can't be deleted.
    if (!dryRun) output(path, "chmod", "-R", "u+w", ...goes);
    if (!dryRun && blocker) output(path, "git", "clean", "-ffdXq", "--", ...buildOutput);
    if (!dryRun && !blocker) output(primary, "git", "worktree", "remove", path);
    freed += size;
    console.log(`${blocker ? "clean " : "remove"}  ${basename(path)}: ${Math.round(size / 1024)} MB${blocker ? `, stays because ${blocker}` : ""}`);
  } catch (error) {
    kept((error as Error).message.trim());
    process.exitCode = 1;
  }
}
console.log(`${dryRun ? "would free" : "freed"} ${(freed / 1024 / 1024).toFixed(1)} GB`);
