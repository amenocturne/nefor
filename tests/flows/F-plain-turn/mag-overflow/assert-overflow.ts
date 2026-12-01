import { readFileSync } from "node:fs";
import assert from "node:assert/strict";

const trace = readFileSync("overflow.jsonl", "utf8").trim().split("\n").map(line => JSON.parse(line));
const required = trace.findIndex(body => body.kind === "fixture.required_delivery");
const overflow = trace.findIndex(body => body.kind === "engine.plugin_transport_failed"
  && body.plugin === "mag" && body.phase === "write" && body.reason.kind === "queue_overflow");
assert(required >= 0 && overflow > required, "starter dispatch must see real overflow after required MAG delivery");
const submit = trace.find(body => body.kind === "chat.input.submit");
assert(submit?.submission_id, "first PTY submission must have a request ID");
const settled = trace.filter(body => body.kind === "agentic_loop.request_completed" && body.request_id === submit.submission_id);
assert.equal(settled.length, 1);
assert.equal(settled[0].status, "error");
assert.equal(settled[0].error.code, "mag_authority_lost");
assert(trace.indexOf(settled[0]) > overflow);
assert(trace.some(body => body.kind === "engine.plugin_process_terminated" && body.plugin === "mag"));
assert(!trace.some(body => body.kind === "mag.run_result"), "loss must not invent a MAG terminal");
