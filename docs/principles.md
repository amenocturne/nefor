## Design and review

**Design for focus.** A contributor working on one part shouldn't have to hold
unrelated parts in mind to change it safely. Keep behavior, contracts and
component-specific docs beside the code they govern, with narrow boundaries
between parts.

**Solve the problem at hand.** Identify what fails today; don't add options,
layers or safeguards for hypothetical problems. Put security, performance and
reliability measures where the threat, bottleneck or failure arises. A network
connection can require protection without turning every local component into an
untrusted peer.

**Follow the Unix philosophy.** Do one thing well and compose with others.
Let a component be finished. Does the change improve how it does its job,
or give it another job?

**Make the right thing easy and the wrong thing hard.** Encode rules in types,
constructors, interfaces and lints rather than asking callers to remember prose.
Make valid use the shortest path and misuse fail early and loudly.

**Explicit over implicit.** Avoid hidden defaults, ambient state, search-path
magic and silent fallbacks. Omitting an optional capability may mean "none",
but shared components must not silently pick policy for their caller. If
spelling out a choice feels tedious, improve the interface; reject missing or
invalid choices rather than guessing.

**Avoid shared mutable state.** Prefer immutable values at module and component
boundaries; local mutation inside a function or a single owner's state is fine.
Independent components maintaining their own copy of state is an intentional
tradeoff. Share mutable state only as a deliberate choice backed by
measurements and reasoning, never "in case it's faster."

**Make meaning explicit.** State what an interface requires and guarantees,
including what stays stable for replacements and saved data. Validate inputs
before acting on them; reject unknown values rather than falling into a
catch-all (preserve them only when forwarding). Represent distinct states as a
closed set (enums in Rust, typed constants or unions in Lua), not ad-hoc
strings or combinations of flags. Take identity from whoever establishes it,
not from a claim in the payload.

**Account for work and resources.** Make clear who can change, cancel or
finish work and who cleans up. After a handoff, even one interrupted halfway,
a defined owner must know how to resolve an uncertain outcome. Process exit
alone doesn't prove that child work stopped.

**Contain failures.** Only dependent work should fail. Make errors and data
loss visible to whoever must respond. A log line isn't enough if code must
act. Never silently drop accepted work, report success for an unknown result
or swallow errors into fallback defaults.

**Leave good examples.** Names and structure should tell the next contributor
where things belong. Avoid catch-alls like `utils`. Prefer clearer code to
inline comments. Rare comments explain constraints the code cannot express—never
how to repeat a workaround; when an unavoidable rule exception is required,
contain it and cite the rule it breaks right at the site. Would the project
improve if others copied this pattern?

**Verify thoroughly, keep tests selectively.** Searching for a deleted feature
can verify a change once without becoming a permanent test. Keep a test only if
its failure identifies a distinct, lasting requirement. Report the behavior
verified, not the number of tests.

**Change behavior deliberately.** A refactor or bug fix doesn't authorize
changing policy or relaxing constraints. Remove superseded implementations;
don't add compatibility shims, migration fallbacks or dual formats unless
explicitly asked. Before 1.0, minor releases may break compatibility, while
patches stay compatible: 0.5.0 may break with 0.4.0, but 0.5.1 must work for
users of 0.5.0.
