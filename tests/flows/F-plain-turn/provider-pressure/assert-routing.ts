import { readFileSync } from "node:fs";
import assert from "node:assert/strict";

const trace = readFileSync("provider-pressure.jsonl", "utf8").trim().split("\n")
  .map(line => JSON.parse(line));
const reported = "conversation.provider.event.reported";
const validated = "conversation.provider.event";
const included = "conversation.provider.context_included";
const pressureId = trace.find(({ peer, body }) => peer === "bus" && body.kind === reported
  && body.text === "Provider burst started")?.body.request_id;
assert(pressureId, "the mock pressure report must still reach other actors");
const deltasFor = (peer: string, kind: string) => trace.filter(row => row.peer === peer
  && row.body.kind === kind && row.body.request_id === pressureId && row.body.event === "text_delta");
assert(deltasFor("bus", reported).length >= 32, "both halves of the mock burst reached the bus");
assert.deepEqual(deltasFor("mag", validated).map(row => row.body.text),
  deltasFor("bus", reported).map(row => row.body.text), "MAG gets all validated deltas in order");
const bodiesOnBus = trace.filter(row => row.peer === "bus").map(row => row.body);
const hosts = bodiesOnBus.filter(body => body.kind === "mag.run_started" && body.run_name === "lead");
assert.equal(hosts.length, 1, "both turns must use one lead host");
// /quit stops the lead host after the turns; only results before that count.
const lastCompletion = trace.findLastIndex(({ body }) => body.kind === "agentic_loop.request_completed");
assert(!trace.slice(0, lastCompletion).some(({ peer, body }) => peer === "bus"
  && body.kind === "mag.run_result" && body.run_id === hosts[0].run_id),
  "settling a turn must not end the lead host");
const submissions = trace.filter(row => row.peer === "engine" && row.body.kind === "chat.input.submit")
  .map(row => row.body);
assert.equal(submissions.length, 4, "the PTY must submit the first prompt and all three queued prompts");
for (const [i, submission] of submissions.entries()) {
  const completed = trace.filter(({ peer, body }) => peer === "engine"
    && body.kind === "agentic_loop.request_completed" && body.request_id === submission.submission_id)
    .map(row => row.body);
  assert.equal(completed.length, 1, "each submission must settle exactly once");
  assert.equal(completed[0].status, "success");
  assert(completed[0].answer.includes(i === 0 ? "Pressure turn answered." : "All three terminal submissions answered."));
}
const unused = trace.filter(({ peer, body }) => peer === "mag" && body.kind.startsWith("conversation.provider.")
  && body.kind !== validated && body.kind !== included);
assert.equal(unused.length, 0, `Unexpected MAG deliveries: ${[...new Set(unused.map(row => row.body.kind))].join(", ")}`);
