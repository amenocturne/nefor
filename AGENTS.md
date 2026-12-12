# nefor — architecture map

## What this is

Agent harness substrate. Pure string-bus engine + separate-process plugins (NCP over JSON-line stdio) + Lua composition. Plugins can be Rust or any language that can produce JSON lines on stdout and consume them on stdin. Lua owns `init.lua` composition, hosted by the Lua executor, which the engine runs as its initial command.

## Layout

- `engine/` — `nefor-engine`: runs its arguments as one initial command, carries lines to and from the processes its clients start, and keeps the one ordered in-memory bus (batch publish, positioned reads). It has no stop policy.
- `executor/` — the Lua executor (`nefor-lua-executor`): Lua VMs, the actor runtime, the `nefor.*` API a config sees, and its bus client. Owns composition dispatch; reaches the engine only over the socket it gets as stdin. In-process Lua test targets live in `executor/tests/`.
- `wrapper/` — the public `nefor`: starts `nefor-engine` with the executor, relays the TUI's private channel, sends the CLI's SIGINT as a stop intent, and starts the next engine after a clean exit that followed a `/new` or `/resume` request.
- `crates/nefor-protocol/` — shared NCP envelope and system-body types, the bus commands and frames (`bus`), line framing, lag reporting and plugin spawn specs shared by the engine and its clients.
- `crates/nefor-launch/` — private launch contract shared by the wrapper, the engine and the executor: build identity, private argv, executable identity checks and log setup.
- `plugins/nefor-tui/` — declarative TUI plugin (Rust): reconciler + line-diff renderer + Lua VM + 15 layout primitives. Hosts the chat surface as a Lua composition (`examples/nefor-agent/chat/init.lua`).
- `plugins/openai-provider/` — generic OpenAI-compatible provider. The compositor uses request-scoped `<prefix>.completion.request` and `<prefix>.completion.event` messages. Configurable base URL + model. Declares `Into` against `generic-provider` types.
- `plugins/tool-gate/` — tool advertisement aggregator + permission gate. Sources advertise via `tools.advertise`; callers invoke via `tool.invoke` with their agent's `approval_policy` (required; declared workflow actions use `action.request` instead); the gate asks the source to prepare and assess the call (`<source>.tool.prepare` / `tool.prepared`), applies the one decision table (policy, mode, assessment) in `src/policy.rs`, then forwards `<source>.tool.invoke`, asks the user, or answers with an error, and echoes `tool.result`. Its only setting is `--deny <tool>`.
- `plugins/mag/` — MAG runtime: compiles `.mag` source into immutable versioned inline program/delta envelopes and executes program constellations or applies deltas — the only execution path; it retains no program cache or callable compiler environment. See its `docs/`. Ships its own kernel Lua tree at `plugins/mag/lua/mag-kernel/` (actor fold, factories, routing, run contexts, observer stream), loaded by the plugin's embedded VM and resolved off `--lua-root`'s parent; `--kernel <path>` overrides it.
- `plugins/basic-tools/` — capability provider for file/image reads, file writes, structured process execution, and explicit POSIX shell scripts (`basic-tools.capability.invoke`). It defines no tools; the model-facing `read_file`/`read_image`/`write_file` tools are built in `lua/libs/basic-tools/`.
- `plugins/git-worktree/` — stateless Git worktree capability provider. `git_worktree_create` is fresh-only; `git_worktree_open` validates explicit reuse. MAG wraps both as typed graph nodes, dispatches through `libs.actions.actor`, and never removes successful worktrees.
- `plugins/mock-plugin/` — scriptable NCP actor for deterministic integration tests. Repository-owned tests never invoke live providers.
- `tools/fake-engine/` — harness that impersonates the engine for plugin-side tests.
- `examples/nefor-agent/init.lua` — default composition. Checks the declared engine release version and loads the checkout loader in development (or bootstraps the pinned Git loader when installed), defines the global `dispatch` hook (delegates to `core.ncp.dispatch`), and spawns every actor via `actor.spawn` (sessions, agentic-loop, providers, mag kernel, tool-gate, lead-workflow, chat).
- `lua/core/` — shipped library: NCP (handshake, broadcast-minus-sender, replay-on-attach, errors), actor runtime, history replay. JSON via the engine-provided `nefor.json`.
- `lua/libs/generic-provider/`, `lua/libs/generic-tool/` — Lua type-registry declarations for provider (`ProviderRequest`, `ProviderInput`, `ChatHistory`) and tool (`ToolCalls`, `ToolResults`) wire types.
- `lua/libs/conversation-manager/` — canonical conversation authority: validates and sequences recorded semantic facts, owns provider-neutral conversation state and projections, and supplies model context reconstructed from those facts. Replay rebuilds this state without re-executing turns.
- `lua/libs/agentic-loop/` — hosts one persistent lead graph per open conversation using the example agent's `examples/nefor-agent/agentic-loop/lead.mag`. It queues input, coordinates turn admission, steering, cancellation and compaction, and uses conversation-manager's canonical context for each new turn. Replay restores the conversation record, not a running MAG graph.
- `mag/` — Nefor's graph library (`mag/lib`), Book (`mag/book`) and examples (`mag/examples`). The compiler, core modules and language guide come from the external `mag` dependency pinned in `Cargo.toml`.
- `lua/libs/mag-workspace/` — MAG workspace management **mechanism** (`libs.mag-workspace`): lays out one writable source workspace per calling node inside its run's folder under the session's MAG folder (`runs/<run id>/<logical node path>/`), and resolves source paths inside it. It never copies canonical packages or docs. Config-owned JSON manifests and prompt fragments remain at `examples/nefor-agent/mag/lib/` and are selected as a separate module/file-input root.
- `lua/libs/mag-context/` — ordered ambient-context assembly shared by the lead and every graph LLM/structured-output actor whose tools include one of `lead-workflow`'s MAG tools (others get only their authored system and the trailing sections, via `mag_context = false`): authored system first, configured reasoner introduction and quick guides, full-book path, the configuration's public MAG modules (embedded as source or listed with their path) and its toolsets rendered from the JSON manifest, then other ambient sections. Modules that are not declared public are never named in the prompt.
- `lua/libs/sessions/` — sessions actor **mechanism** (`libs.sessions.new`): instance-scoped state and composition-selected root, boot/shutdown/resume + jsonl persistence over the bus. The Rust engine exposes only generic filesystem primitives and has no session API or root selection. The test-only escape-hatch surface stays at `tests/lua/sessions/test.lua` and is loaded explicitly by the session test harness.
- `examples/nefor-agent/chat/` — the chat surface's **opinion layer**: `init.lua` (composition root — installs the require searchers and hands view/update to `tui.start`), `statusline.lua` (segments), `slash.lua` (command registry), `commands.lua` (example agent slash/input policy). These `require("libs.chat.<m>")` for the mechanism. The state→view and event/key reducer mechanisms live in `lua/libs/chat/` (see below).
- `lua/libs/chat/` — chat **mechanism** (config-agnostic render/state): `controller.lua` owns deterministic event/key reduction over replaceable named handler groups; `dispatch.lua` combines those groups with explicit duplicate-registration policy. The example contributes command handling as a leaf group and may replace individual lifecycle stages. `entry.lua` (copy-on-write entry model with a global version counter), `entries.lua`, `view.lua` (top-level layout builder — receives the config-owned `statusline`/`slash` render opinions explicitly), `transcript.lua`, `queued_input.lua` (single owner for optimistic queue entries, durable echo reconciliation, steering acceptance, and hard-stop restoration), `workflow_controls.lua` (pure Esc/x/X decisions), `model_selection.lua` (single primitive behind the `/model` picker and every `/model` argument form: pending-pair correlation, atomic provider/model/reasoning-default/context adoption, rollback on rejection), `popups.lua`, `run_panel.lua`, `height_cache.lua` (heights cached by `(version, width)`), `history.lua`, `common.lua`, `at_path.lua`, `log.lua` (debug logging gated on `NEFOR_CHAT_DEBUG`), `sessions.lua`. Downstream configs `require` these instead of copying. Virtual scroll uses gap=0 outer column with spacers flush against a nested content column to avoid phantom-gap position mismatches.
- `lua/libs/cli/` — noninteractive frontend (`libs.cli.start`): submits canonical `chat.input.submit`, waits for correlated whole-request completion and session flush, and prints final text/JSON. Selected by the example agent's `run --frontend cli --prompt ...`; no TUI, stdin REPL, or separate agent loop.
- `lua/libs/startup/` — shared agent-distribution startup parser and explicit mode application. Frontend selection stays in Lua composition, not engine source.
- `lua/libs/lead-workflow/` — lead-workflow **mechanism**: the `mag-write-file` / `mag-preview` / `mag-apply` / `mag-status` / `mag-await` / `mag-terminate` tool surface (`init.lua`) and persona-prompt loader (`role.lua`). The composition supplies the gate to a factory that keeps actor state per instance. The role loader takes an explicit prompt directory. Configs load it directly with `require("libs.lead-workflow")`.
- `lua/libs/compositors/` — actor-spec builders per plugin binary (`libs.compositors.{provider,tools}`): pure mechanism the config composition consumes to spawn provider/tools actors. `tools.capability_tools_spec` wraps a capability binary as a `libs.tool` source (advertises on gate hello, validates invocations, delivers `<name>.capability.invoke`, settles from `capability.result`/`capability.stream`). The composition supplies the tool executable paths, gate name, instruction discovery base, and provider translator factories.
- `lua/libs/tool/` — the uniform tool constructor (`libs.tool`): `define{ name, description, parameters, display, context?, execution?, permission, approval, prepare, execute, cancel? }` checks the schema (`libs.tool.schema`, a closed JSON-Schema keyword subset; `libs.tool.pattern` for `pattern`) and display at definition time; `approval` has one `{ decide, describe }` entry per approval policy (`nefor.tool_approval`: the `ReadOnly < Default` order and the `safe`/`unsure`/`denied` results), `prepare` is a function or `tool.nothing`, and a missing part is a definition-time error; `source{ name, tools }` advertises, validates every call's arguments, answers `tool.prepare` with the tool's `prepare` and decision, runs `execute(args, call)` on invoke, and emits `tool.result`; `actor{ source, gate }` serves a pure-Lua source. Every Nefor tool is built here.
- `lua/libs/read-only-tools/` — config-selected repository instruction discovery and ordinary skill loading, with tool-gate advertisement/dispatch. `build{ instruction_cwd, include, extra_tools = { tool.define{ ... } } }` returns an actor spec; tools use `execute = function(args, call)` and settle through `call.ok(text)` / `call.err(msg)`. The example agent enables `discover_instruction_files`; downstream configs select `skill` or register their own typed tools through the same seam.
- `lua/libs/tool-validator/` — command classification **mechanism** (`libs.tool-validator`): `classify_command(policy, command)` / `classify_argv(policy, argv)` answer `safe`/`unsure`/`denied` from one classifier executable (`da`) and raise when it cannot classify; the command tools and `mag-apply` decide from them. `build{ classifier, classifier_args, command_fastpaths }` (all required; `classifier_args` gives the flags for every policy) returns the actor spec, whose actor only forwards the gate's `chat.tool.permission_request` to the chat popup. `examples/nefor-agent/tool-validator/` holds the example agent's flags.
- `lua/libs/mock-provider/` — provider-shaped mock (`libs.mock-provider`) for scripts run by `mock-plugin --script <file> --lua-root <lua>`: implements the openai-provider completion wire and lifecycle (streaming, reasoning, usage, errors, cancellation, model listing) and takes all answers from a configured `respond(request)` behavior built with `mock.text` / `mock.tool_call(s)` / `mock.error`. It knows no tools, prompts, or MAG. Tests keep their behavior beside the test (e.g. `engine/tests/agentic_cli_mock_e2e/provider.lua`, selected via the example agent's `NEFOR_MOCK_PROVIDER_SCRIPT`).
- `examples/nefor-agent/mock-provider/` — the example agent's interactive mock demo: one `libs.mock-provider` behavior with canned triggers and help text for developers running without a real model.
- `examples/nefor-agent/config/` — settings table consumed by `examples/nefor-agent/init.lua`.

## Path resolution

`nefor` resolves config and writable data directories via XDG-style env vars, with CLI flags taking highest precedence. Plugin commands and immutable runtime source are selected by Lua/distribution helpers:

| Env / launcher input    | CLI flag     | Default                          | Owner / purpose                                                                                        |
| ----------------------- | ------------ | -------------------------------- | ------------------------------------------------------------------------------------------------------ |
| `NEFOR_CONFIG_DIR`      | `--config`   | `$XDG_CONFIG_HOME/nefor`         | Wrapper-selected directory containing `init.lua`                                                       |
| `NEFOR_DATA_DIR`        | `--data-dir` | `$XDG_DATA_HOME/nefor`           | Wrapper-selected writable data root                                                                    |
| `NEFOR_LOG_FILE`        | `--log-file` | `$NEFOR_DATA_DIR/logs/nefor.log` | Engine aggregate log destination; non-empty `NEFOR_LOG_STDERR` takes precedence over every file choice |
| `NEFOR_SESSIONS_DIR`    | —            | `$NEFOR_DATA_DIR/sessions`       | Example agent composition-selected session event-log and MAG root                                            |
| `NEFOR_DEV_DIR`         | —            | (unset)                          | Example agent config: install nefor from this checkout instead of its pin                                    |
| `NEFOR_EXECUTABLE_ROOT` | —            | distribution-managed             | Example agent distribution's plugin-command root                                                             |

The engine executes the exact commands registered by Lua. It has no plugin directory, discovery, manifest, or installation-provenance model; those are distribution concerns.

If no `init.lua` is found, the wrapper prints a friendly error pointing at the README install section.

## Manifesto

[`docs/manifesto.md`](docs/manifesto.md) governs Nefor development. Check every feature design against it before changing code. If a feature conflicts with the manifesto, redesign or reject the feature; only rarely, when the conflict exposes a fundamental mistake, reconsider the manifesto explicitly before making code changes.

## Conventions (enforced)

- Errors: `thiserror` for domain errors, `anyhow` only at the top boundary (`main.rs`).
- No `unwrap()` / `expect()` outside tests.
- Newtype every domain ID (`PluginId`, `SessionId`, `RunId`, `NodeId`, `FiringId`, `ChatId`, `ConfigDir`, `DataDir`).
- Enums (ADTs) for state; no boolean flags alongside sentinel variants.
- Immutability by default; I/O only at boundaries.
- No YAML/TOML/JSON config schema in core — config is `init.lua`.
- Plugins are separate OS processes communicating via NCP (see `docs/protocol.md`).
- Comments only for non-obvious _why_; code is self-documenting for _what_.
- No `#[allow(dead_code)]` once a feature is implemented: delete the dead code instead. Unfinished work in progress may carry it temporarily, but it must be gone before the change lands.

## Comments

A comment says why, or what the code itself cannot say. Do not restate what the
code already does.

- **Invariants and contracts go into code first.** Prose stating an invariant or
  contract is a signal to check whether the code can enforce it, not a keeper.
  First try to express it as a unit test, a state machine, or a type-level
  restriction; prose drifts and breaks as code changes.
- **Library documentation stays.** Comments that read as real library
  documentation (in the style of `tokio`'s docs) stay and may grow; that is the
  place for nuances.
- **No task, phase, decision, or spec-section IDs in code.** Work organization
  is internal; never reference those IDs in code or comments (for example,
  `Task 4` or `§3.2`).
- **No change history.** Git has it; do not describe what the code used to do or
  what a commit changed.
- **Past incidents behind surprising behavior.** Decide case by case whether the
  incident belongs in a comment or only in git.
- **No numbers the code can change.** Do not put counts or limits in comments
  that drift when the code changes (for example, `"the four handlers"`).
- **Test comments.** Comment a test only when its intent is not clear from its
  name; do not narrate test steps (for example, `// arrange`).
- **Banners and dividers.** Use them (for example, `// === Helpers ===`) only
  where code teaches how it works, such as `examples/`. Elsewhere, do not add
  them; a file that needs banners to navigate probably needs splitting.
- **The example config has its own standards.** `examples/nefor-agent/` reads
  like a guide to how Nefor works, with as many comments as that takes.
- **Wrong comments.** Delete or fix any wrong comment in the change that touches
  the code.

## Commands

- Verification breadth is part of this repository's workflow, not a generic completion ritual. During development, run only tests targeted at the code and behavior that changed.
- For an ordinary scoped code commit, run the relevant targeted tests and then `just check` once. This is the repository-defined completion lane; do not add broader suites merely because the work is being committed. Documentation-only changes need only their relevant documentation checks.
- Run subsystem recipes such as `just test-example`, `just test-tui-chat`, only when the affected behavior requires them. Run `just test-integration` only for changes crossing the process-level integration boundaries it covers. Reserve `just test-all` for changes with an actual cross-workspace blast radius, release validation, or an explicit assignment naming that breadth. Reaching the end of a work unit, verification phase, or commit is not itself a trigger for any broader check. Do not run multiple broad recipes as cumulative reassurance.
- `just run` — launch engine with `./examples/nefor-agent` config (debug build). Sets `NEFOR_DEV_DIR` (the example config installs nefor from this checkout) for both the example config and TUI.
- `just check` — formatting, clippy with warnings as errors (as in CI), selene Lua lint, documentation, the focused fast confidence set, and verification-lane completeness; the ordinary scoped pre-commit check.
- `just test` / `just test-default` — every bounded default deterministic target, including the registered non-Cargo default checks. Bare workspace Cargo exposes the same Rust target membership.
- `just test-full` / `just test-all` — every deterministic default and full target plus the registered non-Cargo full checks. Full Cargo targets require their package's `full-tests` feature and remain absent from bare Cargo. Rust targets and runtime helpers are produced once, captured in an immutable manifest, signed on macOS, and executed directly through the watchdog; stable doctests are the explicit conventional Cargo/rustdoc exception before signing. See `docs/testing.md`.
- `just lint` — workspace-wide Clippy with `-D warnings`, as CI runs it; `just check` already includes it.
- `just lint-lua` — selene over every tracked Lua file (also part of `just check`); `just lint-deps` — cargo-machete for unused Cargo dependencies (CI).
- `just fmt` — rustfmt.
- `just build` — release build into `target/release/`.

Development builds omit debug information for workspace crates and dependencies.
For source-level backtraces, opt in with `CARGO_PROFILE_DEV_DEBUG=line-tables-only`;
for full debugger information, use `CARGO_PROFILE_DEV_DEBUG=2`.

### Worktree cleanup

Use `just prune-worktrees --dry-run` to see what the maintenance recipe would
remove from the primary checkout's `.worktrees/`. It uses local `main` and
never deletes branches. Untracked files under `plugins/mag/output-drafts/`
and Git-ignored files under the checkout's root `target/` are disposable,
even if you wrote them by hand. Any other untracked or ignored file (including
ignored files in `output-drafts/` or untracked, non-ignored files in `target/`)
and any tracked change keep the entire worktree out of cleanup.

Removal is supported only with native Bun on Apple Silicon macOS. The recipe
checks a bounded kernel mount listing for mounts at, above, or beneath a
candidate (except the host root) and needs Apple's `ps` and `lsof` to inspect
cwd for processes running as your effective user. Linux removal stays disabled until
same-device bind mounts and cwd inspection can be qualified. On unqualified
hosts `--dry-run` only inventories registrations; it does not report any as
safe to remove.

Each worktree is decided separately. If a candidate's cwd, mount, or Git
safety check is inconclusive, the recipe reports the reason, counts it as
`kept`, and continues. A successful run can leave worktrees behind; read the
`keep` lines before assuming cleanup is complete. Dry-run applies the same
eligibility checks without deleting anything; live cleanup checks again before
removal. Failure to establish the initial registration inventory is fatal;
a failed refresh keeps only the candidate being rechecked. A failed targeted
removal makes the command fail, but later eligible candidates are still processed.
Git removes only the selected checkout and its registration, never unrelated
registrations. Cleanup passes force only when the final checks find permitted
untracked drafts, which Git's non-force removal would refuse. A failed removal
is never retried with force.

The checks are snapshots, not atomic with removal. Run
cleanup only while no other cleanup is running and no process can start using
a worktree, change cwd into or within one, edit files, change mounts, or change
Git refs or worktree registrations. The cwd check does not account for other
users, elevated jobs, or processes using the worktree without a cwd there.

## Protocol docs

- Current NCP behavior: `docs/protocol.md`.
- Architecture/writing principles: `docs/principles.md`.
- Execution layers (engine / plugins / Lua trait layer / MAG): `docs/architecture.md`.

## Architecture

[`docs/architecture.md`](docs/architecture.md) is the canonical current architecture and ownership guide, including the engine, plugins, Lua composition and libraries, and MAG layers. Keep placement guidance there rather than duplicating it here.

## Compatibility policy (pre-public)

Compatibility guarantees apply to published releases: `0.y.x` stays backwards compatible with `0.y.0`, while a new minor release may break compatibility. Prefer the clean shape over migration paths, compat shims, or old-session support: do not build fallbacks for prior wire formats, session layouts, or config shapes; delete replaced code instead of deprecating it. Old sessions failing to resume across a minor bump is acceptable. This holds until the project goes public and gains daily-driver users.

## Versioning

Keep the workspace version in `Cargo.toml` at the last published release, currently `0.4.0`, while developing. Identify unreleased work by its Git commit; do not assign the next release version to work in progress.

Change the version or create and publish a stable release tag only when the user explicitly requests a release. Ordinary commits and pushes do not create releases. For a requested release, select the version relative to the last published release: breaking changes require a new minor version; compatible changes use a patch version. Release tags use `v0.x.y`.

## Git

- **Rebase, not merge.** Always rebase feature branches onto main before fast-forwarding. No merge commits in the history.
- Check `git log --oneline -10` before your first commit to match existing message style.
- Minimal one-line commit messages — no body unless the "why" isn't obvious from the diff.
- No Co-Authored-By lines, no emoji prefixes, no conventional-commit prefixes.
