## Design and review

**Solve the problem at hand.** Identify what fails today. Put security,
performance and reliability measures where the threat, bottleneck or failure
arises. A network connection can require protection without turning every
local component into an untrusted peer.

**Follow the Unix philosophy.** Do one thing well and compose with others.
Let a component be finished. Does the change improve how it does its job,
or give it another job?

**Avoid defaults.** A default makes a decision for the caller. If spelling out
the choice feels tedious, improve the interface first. Reject a missing required
choice rather than guessing. Make correct use the easiest way to use the API.

**Make meaning explicit.** Show what an interface requires and guarantees,
including what stays stable for replacements and saved data. Validate inputs
before acting on them. Represent distinct states directly, not with magic
strings or combinations of flags. Take identity from whoever establishes it,
not from a claim in the payload.

**Account for work and resources.** Make clear who can change, cancel or
finish work and who cleans up. After a handoff, even one interrupted halfway,
someone must know how to resolve an uncertain outcome. Process exit alone
doesn't prove that child work stopped.

**Contain failures.** Only dependent work should fail. Make errors and data
loss visible to whoever must respond. A log line isn't enough if code must
act. Never silently drop accepted work or report success for an unknown result.

**Leave good examples.** Names and structure should tell the next contributor
where things belong. Avoid catch-alls like `utils`. Prefer clearer code to
comments. Rare comments explain constraints the code cannot express, not how
to repeat a workaround. Would the project improve if others copied this pattern?

**Verify thoroughly, keep tests selectively.** Searching for a deleted feature
can verify a change once. Keep a test only if its failure identifies a distinct,
lasting requirement. Report the behavior verified, not the number of tests.

**Change behavior deliberately.** A refactor doesn't authorize changing policy.
Remove superseded implementations. Before 1.0, minor releases may break
compatibility. Patches contain only compatible fixes and improvements:
0.5.0 may break with 0.4.0, but 0.5.1 must work for users of 0.5.0.
