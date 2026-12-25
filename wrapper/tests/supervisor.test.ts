// How `nefor` starts and stops its engine: exit codes, signals, and the terminal afterwards.
// A shell script stands in for the engine, and the test speaks the engine's side of the channel.
import { afterAll, beforeEach, expect, test } from "bun:test";
import {
  copyFileSync, existsSync, linkSync, mkdirSync, mkdtempSync, openSync, readFileSync, rmSync, writeFileSync,
} from "node:fs";
import { createConnection } from "node:net";
import { resolve } from "node:path";
import { createInterface } from "node:readline";
import { inTerminal } from "../../tests/in-terminal.ts";

const repo = resolve(import.meta.dir, "../..");
const built = resolve(repo, process.env.CARGO_TARGET_DIR || "target", "debug/nefor");
mkdirSync(`${repo}/tmp`, { recursive: true });
const scratch = mkdtempSync(`${repo}/tmp/supervisor.`);
afterAll(() => rmSync(scratch, { recursive: true }));

// Says how it was started, then runs until the test writes its exit code.
const engineScript = `#!/bin/sh
cd "$(dirname "$0")"
echo "engine diagnostic" >&2
(: <&3) 2>/dev/null && touch inherited-a-file
echo $PPID > nefor-pid
echo $$ > engine-pid
echo "$NEFOR_PRIVATE_SESSION_REQUEST_ID" > request-id
[ -e is-slow-to-stop ] && trap 'touch was-told-to-stop' TERM
printf '%s\\n' "$@" > arguments.part
mv arguments.part arguments
while [ -e arguments ] && [ ! -s exit-code ]; do sleep 0.02; done
code=$(cat exit-code)
rm arguments exit-code
exit "$code"
`;
writeFileSync(`${scratch}/nefor-engine`, engineScript, { mode: 0o755 });
writeFileSync(`${scratch}/nefor-lua-executor`, "#!/bin/sh\n", { mode: 0o755 });

/** macOS checks every new program when it first starts, which takes seconds. A link is not a new one. */
function link(program: string, path: string) {
  try {
    linkSync(program, path);
  } catch {
    copyFileSync(program, path); // They are on different disks.
  }
}

let root: string;
beforeEach(() => {
  root = mkdtempSync(`${scratch}/`);
  mkdirSync(`${root}/config`);
  mkdirSync(`${root}/data`);
  writeFileSync(`${root}/config/init.lua`, "");
  // `nefor` finds the other two beside itself.
  link(built, `${root}/nefor`);
  link(`${scratch}/nefor-engine`, `${root}/nefor-engine`);
  link(`${scratch}/nefor-lua-executor`, `${root}/nefor-lua-executor`);
});

function read(name: string) {
  return readFileSync(`${root}/${name}`, "utf8").trim();
}

async function fileAppears(name: string) {
  while (!existsSync(`${root}/${name}`)) await Bun.sleep(10);
}

async function engineStarted() {
  await fileAppears("arguments");
  return read("arguments").split("\n");
}

function endEngine(exitCode: number) {
  writeFileSync(`${root}/exit-code`, `${exitCode}`);
}

/** Connects to `nefor` the way the engine does. */
async function openChannel() {
  const [_executor, _config, _data, flag, path] = await engineStarted();
  expect(flag).toBe("--channel");
  const socket = createConnection(path);
  const lines = createInterface({ input: socket })[Symbol.asyncIterator]();
  return {
    say: (message: object) => socket.write(JSON.stringify(message) + "\n"),
    hear: async () => JSON.parse((await lines.next()).value),
    close: () => socket.end(),
  };
}

function expectEngineGone() {
  expect(() => process.kill(Number(read("engine-pid")), 0)).toThrow("ESRCH");
}

// === nefor exec ===

function startExec() {
  return Bun.spawn(
    [`${root}/nefor`, "--config", `${root}/config`, "--data-dir", `${root}/data`, "exec", "line one\nline two"],
    {
      stdio: ["ignore", "ignore", "ignore", openSync(built, "r")], // The fourth is for nefor alone.
      env: { ...process.env, NEFOR_PRIVATE_SESSION_REQUEST_ID: "of the session it was started from" },
    },
  );
}

test("the engine gets nefor's folders, the channel and the config's own arguments", async () => {
  const nefor = startExec();
  const [executor, config, data, , , ...own] = await engineStarted();
  expect([executor, config, data]).toEqual([`${root}/nefor-lua-executor`, `${root}/config`, `${root}/data`]);
  expect(own).toEqual(["--exec", "--mode", "auto"]);
  expect(existsSync(`${root}/inherited-a-file`)).toBe(false);
  expect(read("request-id")).toBe("");
  nefor.kill("SIGTERM");
  await nefor.exited;
});

for (const [signal, exitCode] of [["SIGINT", 130], ["SIGTERM", 143]] as const) {
  test(`${signal} while the engine is still starting ends both`, async () => {
    const nefor = startExec();
    await engineStarted();
    nefor.kill(signal);
    expect(await nefor.exited).toBe(exitCode);
    expectEngineGone();
  });
}

test("Ctrl+C before the config is ready lets the engine save the session", async () => {
  const nefor = startExec();
  const channel = await openChannel();
  nefor.kill("SIGINT");
  expect(await channel.hear()).toEqual({ type: "shutdown" });
  channel.say({ type: "flushed" });
  expect(await channel.hear()).toEqual({ type: "flush_received" });
  channel.close();
  endEngine(0);
  expect(await nefor.exited).toBe(130);
});

async function interruptTurn() {
  const nefor = startExec();
  const channel = await openChannel();
  channel.say({ type: "ready", session_id: "test" });
  const prompt = await channel.hear();
  expect(prompt.control).toEqual({ type: "prompt", text: "line one\nline two" });
  nefor.kill("SIGINT");
  expect(await channel.hear()).toEqual({ type: "shutdown" });
  return { nefor, channel };
}

test("Ctrl+C during a turn lets the engine save the session", async () => {
  const { nefor, channel } = await interruptTurn();
  channel.say({ type: "flushed" });
  expect(await channel.hear()).toEqual({ type: "flush_received" });
  channel.close();
  endEngine(0);
  expect(await nefor.exited).toBe(130);
});

test("an engine that ends without saving is a failure", async () => {
  const { nefor, channel } = await interruptTurn();
  channel.close();
  endEngine(0);
  expect(await nefor.exited).toBe(1);
});

// === nefor with a screen ===

function startScreen() {
  const terminal = Bun.spawn(inTerminal(`
    cd "${root}"
    trap : INT # Ctrl+C is for nefor; this shell still has to look at the terminal afterwards.
    stty cols 80 rows 24
    stty -a > terminal-before
    ./nefor --config config --data-dir data
    echo $? > status
    stty -a > terminal-after
    touch finished
  `), { stdin: "pipe", stdout: "pipe" });
  const output = terminal.stdout.text();
  return {
    type: (text: string) => {
      terminal.stdin.write(text);
      terminal.stdin.flush();
    },
    async end() {
      await fileAppears("finished");
      terminal.stdin.end();
      expect(terminalSettings("terminal-after")).toBe(terminalSettings("terminal-before"));
      return { exitCode: Number(read("status")), output: (await output).replaceAll("\r", "") };
    },
  };
}

function terminalSettings(file: string) {
  return read(file).replace(/-?pendin/, ""); // Set by the system itself when a program changes the others.
}

async function screenIsUp(screen: ReturnType<typeof startScreen>) {
  const channel = await openChannel();
  screen.type("x");
  expect(await channel.hear()).toEqual({ input: { kind: "key.x" } });
  return channel;
}

function expectPointerToLog(output: string) {
  expect(output).toContain("engine exited with");
  expect(output).toContain("nefor.log for details");
}

test("an engine that fails gives its exit code and the terminal back", async () => {
  const screen = startScreen();
  (await screenIsUp(screen)).close();
  endEngine(17);
  const { exitCode, output } = await screen.end();
  expect(exitCode).toBe(17);
  expectPointerToLog(output);
  expect(output).not.toContain("engine diagnostic");
});

test("a killed engine gives the terminal back", async () => {
  const screen = startScreen();
  await screenIsUp(screen);
  process.kill(Number(read("engine-pid")), "SIGKILL");
  const { exitCode, output } = await screen.end();
  expect(exitCode).toBe(137);
  expectPointerToLog(output);
});

test("an engine that closed the channel and hangs can still be stopped", async () => {
  const screen = startScreen();
  (await screenIsUp(screen)).close();
  process.kill(Number(read("nefor-pid")), "SIGTERM");
  const { exitCode, output } = await screen.end();
  expect(exitCode).toBe(143);
  expectPointerToLog(output);
  expectEngineGone();
});

test("Ctrl+C before the screen is up stops the engine and shows what it said", async () => {
  const screen = startScreen();
  await engineStarted();
  screen.type("\x03");
  const { exitCode, output } = await screen.end();
  expect(exitCode).toBe(143);
  expectPointerToLog(output);
  expect(output).toContain("for details\nengine diagnostic\n");
  expectEngineGone();
});

test("the config can close the screen and say why", async () => {
  const screen = startScreen();
  const channel = await screenIsUp(screen);
  channel.say({ kind: "close", message: "nothing to show" });
  expect(await channel.hear()).toEqual({ frontend_quit: true });
  channel.close();
  endEngine(0);
  const { exitCode, output } = await screen.end();
  expect(exitCode).toBe(0);
  expect(output).toContain("\x1b[?25hnefor: nothing to show\n");
});

test("a drag that rests at the edge of a list keeps scrolling it", async () => {
  const screen = startScreen();
  const channel = await screenIsUp(screen);
  const children = Array.from({ length: 100 }, (_, at) => ({ kind: "text", content: `line ${at}` }));
  const list = { kind: "scrollable", key: "list", child: { kind: "column", children } };
  channel.say({ kind: "view", root: list });
  // The place of a list is told when the config moves it.
  const moveDown = async () => {
    channel.say({ kind: "scroll_by", key: "list", delta: 1 });
    return (await channel.hear()).input.scroll_y;
  };
  expect(await moveDown()).toBe(1);
  screen.type("\x1b[<0;1;1M\x1b[<32;1;24M");
  expect((await channel.hear()).input.kind).toBe("mouse.click");
  let row = await moveDown();
  while (await moveDown() === row + 1) {
    row += 1;
    await Bun.sleep(10);
  }
  screen.type("\x1b[<0;9;24m");
  const { kind, selected_text } = (await channel.hear()).input;
  expect(kind).toBe("mouse.release");
  expect(selected_text).toStartWith("line 1\nline 2\n");
  expect(selected_text.split("\n").length).toBeGreaterThan(24);
  channel.close();
  endEngine(0);
  await screen.end();
});

async function askForAnotherSession(channel: Awaited<ReturnType<typeof openChannel>>) {
  channel.say({ next_session: { resume: "saved", request_id: "request" } });
  expect(await channel.hear()).toEqual({ accepted: true });
}

test("another session gets an engine of its own and the same screen", async () => {
  const screen = startScreen();
  const first = await screenIsUp(screen);
  await askForAnotherSession(first);
  screen.type("y"); // Nobody is there to hear it yet.
  first.close();
  endEngine(0);
  while (existsSync(`${root}/arguments`)) await Bun.sleep(10);
  const second = await openChannel();
  expect(read("arguments")).toContain("--resume\nsaved");
  expect(read("request-id")).toBe("request");
  expect(await second.hear()).toEqual({ input: { kind: "key.y" } });
  second.close();
  endEngine(3);
  expect((await screen.end()).exitCode).toBe(3);
});

test("no other session starts after a signal", async () => {
  writeFileSync(`${root}/is-slow-to-stop`, "");
  const screen = startScreen();
  const channel = await screenIsUp(screen);
  await askForAnotherSession(channel);
  process.kill(Number(read("nefor-pid")), "SIGTERM");
  await fileAppears("was-told-to-stop");
  channel.close();
  endEngine(0);
  expect((await screen.end()).exitCode).toBe(0);
  expect(existsSync(`${root}/arguments`)).toBe(false);
});

test("a second signal kills an engine that is slow to stop", async () => {
  writeFileSync(`${root}/is-slow-to-stop`, "");
  const screen = startScreen();
  await screenIsUp(screen);
  process.kill(Number(read("nefor-pid")), "SIGTERM");
  await fileAppears("was-told-to-stop");
  process.kill(Number(read("nefor-pid")), "SIGTERM");
  expect((await screen.end()).exitCode).toBe(137);
  expectEngineGone();
});
