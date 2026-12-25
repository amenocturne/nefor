// Runs a test command away from the terminal and leaves nothing behind:
//
//   bun tools/run-isolated.ts [--limit SECONDS] COMMAND [ARG ...]
//
// The command gets a session of its own, without a terminal, so a test that starts a screen cannot
// take over the terminal the tests were started from: it has no /dev/tty to open. When the command
// ends, runs past the limit, or the tests are stopped, whatever is left in its session is stopped too.
import { dlopen } from "bun:ffi";

const defaultLimitSeconds = 3600;
const secondsToClose = 2;

const libc = dlopen(process.platform === "darwin" ? "libSystem.dylib" : "libc.so.6", {
  getsid: { args: ["i32"], returns: "i32" },
});

type Stream = "stdout" | "stderr";
type Task = {
  command: string[];
  limitSeconds: number;
  onOutput: (stream: Stream, text: Uint8Array) => Promise<unknown> | void;
  cwd?: string;
};

/** Becomes the exit code to end with when somebody stops the tests, for example with Ctrl+C. */
export const stopped = new Promise<number>(resolve => {
  process.on("SIGINT", () => resolve(130));
  process.on("SIGTERM", () => resolve(143));
  process.on("SIGHUP", () => resolve(129));
});

type Process = { pid: number; command: string };

function processesInSession(session: number): Process[] {
  const everyone = Bun.spawnSync(["ps", "-axo", "pid=,command="]).stdout.toString();
  return everyone.trim().split("\n")
    .map(line => line.trim())
    .map(line => ({ pid: parseInt(line), command: line.slice(line.indexOf(" ") + 1) }))
    .filter(({ pid }) => libc.symbols.getsid(pid) === session);
}

function list(processes: Process[]) {
  return processes.map(({ pid, command }) => `  ${pid} ${command.slice(0, 200)}`).join("\n");
}

function signalAll(processes: Process[], signal: "SIGTERM" | "SIGKILL") {
  for (const { pid } of processes) {
    try {
      process.kill(pid, signal);
    } catch (error) {
      if (error.code !== "ESRCH") throw error; // It ended by itself meanwhile.
    }
  }
}

async function stopSession(session: number) {
  const start = performance.now();
  for (;;) {
    const left = processesInSession(session);
    if (!left.length) return;
    const seconds = (performance.now() - start) / 1000;
    if (seconds > 10) throw new Error(`these did not end when killed:\n${list(left)}`);
    signalAll(left, seconds < secondsToClose ? "SIGTERM" : "SIGKILL");
    await Bun.sleep(50);
  }
}

/** Counts seconds one by one, so the time a laptop sleeps with its lid closed doesn't count. */
function awakeFor(seconds: number) {
  const { promise, resolve } = Promise.withResolvers<"past the limit">();
  let passed = 0;
  const timer = setInterval(() => {
    passed += 1;
    if (passed >= seconds) resolve("past the limit");
  }, 1000);
  return { promise, cancel: () => clearInterval(timer) };
}

/** Returns the command's exit code: 124 past the limit, 128 and the signal when it was stopped. */
export async function runIsolated({ command, limitSeconds, onOutput, cwd }: Task): Promise<number> {
  const child = Bun.spawn(command, {
    detached: true, // In a new session.
    stdin: "ignore",
    stdout: "pipe",
    stderr: "pipe",
    env: process.env, // Without it Bun leaves out what the script itself has set.
    cwd,
  });

  async function passOn(stream: Stream) {
    for await (const text of child[stream]) await onOutput(stream, text);
  }
  const allPassedOn = Promise.all([passOn("stdout"), passOn("stderr")]).then(() => true);

  const limit = awakeFor(limitSeconds);
  const end = await Promise.race([child.exited, limit.promise, stopped.then(() => "stopped" as const)]);
  limit.cancel();

  const left = processesInSession(child.pid);
  const name = command.join(" ");
  const say = (text: string) => onOutput("stderr", Buffer.from(`run-isolated: "${name}" ${text}\n`));
  if (end === "past the limit") {
    await say(`ran past its limit of ${limitSeconds} s. Still running, and stopped now:\n${list(left)}`);
  } else if (end !== "stopped" && left.length) {
    await say(`ended and left these running, stopped now:\n${list(left)}`);
  }
  await stopSession(child.pid);

  // A process that moved to a session of its own can hold the output open for as long as it lives.
  if (!await Promise.race([allPassedOn, Bun.sleep(1000)])) {
    await say("ended, but something it started still holds its output, so the end of it may be missing");
  }

  if (end === "past the limit") return 124;
  if (end === "stopped") return stopped;
  return end;
}

export function print(stream: Stream, text: Uint8Array) {
  return Bun.write(Bun[stream], text);
}

async function main() {
  const args = Bun.argv.slice(2);
  const limitSeconds = args[0] === "--limit" ? Number(args.splice(0, 2)[1]) : defaultLimitSeconds;
  if (!args.length || !(limitSeconds > 0)) {
    console.error("usage: bun tools/run-isolated.ts [--limit SECONDS] COMMAND [ARG ...]");
    process.exit(2);
  }
  process.exit(await runIsolated({ command: args, limitSeconds, onOutput: print }));
}

if (import.meta.main) await main();
