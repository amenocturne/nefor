import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { basename, join } from "node:path";

const [bundle, sessions, engineLog] = Bun.argv.slice(2);
assert(bundle && sessions && engineLog, "usage: bun assert-session-switch.ts BUNDLE SESSIONS ENGINE_LOG");
const read = (file: string) => readFileSync(file, "utf8");
const artifact = (file: string) => read(join(bundle, file));
const count = (text: string, marker: string) => text.split(marker).length - 1;

const verdict = JSON.parse(artifact("verdict.json"));
assert.equal(verdict.status, "pass", "the PTY scenario must pass first");
assert.equal(verdict.exit_code, 0, "/quit must exit cleanly");

// A fresh screen and a restored screen can also come from an in-process switch.
// Require three engine boots but one uninterrupted alternate-screen lifetime.
const raw = artifact("pty.raw");
assert.deepEqual(raw.match(/\x1b\[\?1049[hl]/g), ["\x1b[?1049h", "\x1b[?1049l"], "terminal closed or reopened during handoff");
const log = read(engineLog);
assert.equal(count(log, " nefor starting config_dir="), 3, "expected one engine boot per opening");

const notice = "instructions(notice-fixture)";
const empty = artifact("capture-01.txt");
assert.doesNotMatch(empty, /copper lantern|Polished with model:|instructions\(notice-fixture\)/, "new session leaked the first session's transcript");
const restored = artifact("capture-02.txt");
assert.equal(count(restored, "Save the copper lantern"), 1, "seed prompt must restore once");
assert.equal(count(restored, notice), 1, "the real file-read notice must restore once");

const files = readdirSync(sessions).filter(file => file.endsWith(".jsonl"));
assert.equal(files.length, 1, "the populated session must survive and the empty one must not persist");
const filename = join(sessions, files[0]);
const text = read(filename);
assert(text.endsWith("\n"), "session file was not fully flushed");
const [header, ...rows] = text.trimEnd().split("\n").map(line => JSON.parse(line));
assert.equal(header.session_id, basename(filename, ".jsonl"));
const bodies = rows.map(row => JSON.parse(row.payload).body);
assert.deepEqual(bodies.filter(body => body.kind === "chat.input.submit").map(body => body.text), [
  "Save the copper lantern", "Polish the saved lantern", "Recall the saved item",
], "submissions must survive in order without replaying old input or persisting slash commands");
assert.equal(bodies.filter(body => body.kind === "basic-tools.file.execute").length, 1, "restoring history must not execute the saved file read again");
console.log("Session switch: three boots, one terminal lifetime, one saved transcript and one file read.");
