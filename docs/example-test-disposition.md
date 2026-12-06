# Example agent test disposition

Inventory taken before retiring the old example agent fixtures. The table records
paths found by searching tracked files outside `examples/` for `examples/nefor-agent`.
The table records those tracked references, including descriptive and packaging
references. “Keep” means the seed still supplies the input, or the reference is
informational; no code change is needed for that path. Paths are repo-relative.

## Assertions retired or narrowed

- `example_startup_test`: **replace** the fresh/resumed TUI prompt outcome with
  `F-startup-10` and `F-startup-11`, which assert an answer to the initial
  prompt and restoration plus an answer to the resumed prompt. **Delete** the
  literal `init.lua` actor registration and ordering checks: no flow checks
  those implementation details. Keep shared parser, explicit mode application,
  readiness-library behavior, and the no-personal-state-tracking checks.
- `conversation_manager_test`: **delete** the two source-text checks for
  subscription order. No flow checks how the actors register; the shared service,
  runtime, domain, compaction, and wire tests remain, as do process replay tests.
- `example_lead_role_test`: **delete** assertions about the former example agent's
  lead and worker prompt wording, including the removed plan gate. No flow
  checks those clauses. Keep role loading and bounded context using local
  fixture prompts; the corpus test checks that the seed leaves MAG tutorials
  to ambient context. The public-prompt guard scans the checked-in fragments
  and assembled lead and worker prompts for known personal markers and home paths.
- `lead_turn`: the removed requirement to advertise `write-review` has no
  replacement flow; the shared plan gate itself was removed, along with its
  plan-only tests.
- `structured_output_test.lua`: a disabled-compaction worker no longer
  advertises `self_compact`. No replacement flow. Retain the typed draft,
  validation, submit, and admission checks.
- The deleted development composition has no replacement flow for its private
  virtual entry. The engine's generic virtual CLI argv test and the example agent's
  real headless frontend tests stay.

## Keep the evidence the pack does not supply

- `agentic_cli_mock_e2e` stays. `F-tools-03`–`06` cover the lead's visible
  unknown-tool answer, lead allowlist, and non-effect, not worker-specific
  allowlists or non-dispatch at the tool source. `F-status-and-errors-10`
  checks abnormal TUI exit, not headless SIGINT or each plugin's death and
  settlement. There is no equivalent flow for giant-result persistence and
  bounds, replay-reader failure, or canonical settlement.
- `F-sessions-04` and `F-sessions-05` check the visible headless resume and
  retained ID. `F-sessions-06` verifies last-used model restoration via the mock
  answer in cold CLI resume and supervised TUI resume. Retain the separate
  saved-provider case.
- `F-busy-and-cancel-01` checks the queued row; `F-busy-and-cancel-03` verifies
  that multiple queued submissions arrive as one newline-joined message.
  `F-busy-and-cancel-08` checks lead interruption. The pack also covers steering,
  restoring queued text, and opening rewind; it does not claim the full triple-Esc
  outcome. Retain lower-level settlement checks.
- Plugin/compiler contracts and tests for sessions, conversation state,
  workflow graphs, tool policy and TUI reduction remain below the flow pack.
  Approval checks remain after deleting the plan gate and obsolete chat
  extension fixtures. The standalone TUI link callback is tested separately.

## Tracked reference inventory

| Path at baseline | Disposition |
| --- | --- |
| `.github/workflows/release.yml` | Keep unchanged. |
| `CHANGELOG.md` | Keep and update: Remove the old plan-gate claim. |
| `AGENTS.md` | Keep and update: Remove the retired virtual CLI description. |
| `README.md` | Keep unchanged. |
| `crates/nefor-mag/benches/mag_compile.rs` | Keep unchanged. |
| `crates/nefor-mag/benches/support/cache_scenarios.rs` | Keep unchanged; later moved to `crates/nefor-mag-bench-support/src/cache_scenarios.rs`. |
| `docs/architecture.md` | Keep and update: Remove the plan-gate and legacy chat extension descriptions. |
| `docs/glossary.md` | Keep and update: Remove the example agent plan-gate description. |
| `docs/index.md` | Keep unchanged. |
| `docs/plugin-authoring.md` | Keep unchanged. |
| `docs/testing.md` | Keep and update: Document mock process prerequisites and test disposition. |
| `executor/src/lua/bindings/engine.rs` | Keep unchanged. |
| `executor/src/lua/vm.rs` | Keep unchanged. |
| `engine/src/main.rs` | Keep unchanged. |
| `engine/src/ncp/broker.rs` | Keep unchanged. |
| `engine/tests/agentic_cli_mock_e2e.rs` | Keep and update: Use prepared Lua dependencies, current tool lists and persistent project-skill coverage. |
| `engine/tests/compaction_process/init.lua` | Keep unchanged. |
| `engine/tests/conversation_manager_test.rs` | Keep and update: Keep subsystem tests; delete source-text wiring checks (above). |
| `engine/tests/cooperative_session_resume_integration.rs` | Keep unchanged. |
| `executor/tests/instruction_files_test.rs` | Keep unchanged. |
| `executor/tests/plugin_libs_test.rs` | Keep unchanged. |
| `executor/tests/read_only_tools_test.rs` | Keep unchanged. |
| `executor/tests/example_agentic_cli_test.rs` | Keep unchanged. |
| `executor/tests/example_agentic_workflow_test.rs` | Keep unchanged. |
| `executor/tests/example_lead_role_test.rs` | Keep and update: Use role-loader fixtures and check the public prompts for personal markers and paths. |
| `executor/tests/example_lead_workflow_test.rs` | Keep: its Lua fixture no longer exercises the removed plan gate and now answers the actual lead conversation request. |
| `executor/tests/example_ncp_test.rs` | Keep unchanged. |
| `executor/tests/example_openai_provider_test.rs` | Keep unchanged. |
| `engine/tests/example_sessions_test.rs` | Keep unchanged. |
| `engine/tests/example_startup_test.rs` | Keep and update: Keep library contracts; replace the TUI boot outcome and delete wiring checks (above). |
| `executor/tests/example_tool_gate_test.rs` | Keep unchanged. |
| `executor/tests/example_tool_validator_test.rs` | Keep unchanged. |
| `executor/tests/tool_gate_lua_test.rs` | Keep unchanged. |
| `flake.nix` | Keep unchanged. |
| `justfile` | Keep unchanged. |
| `lua/core/actor.lua` | Keep unchanged. |
| `lua/core/ids.lua` | Keep unchanged. |
| `lua/core/ncp.lua` | Keep unchanged. |
| `lua/libs/README.md` | Keep unchanged. |
| `lua/libs/chat/at_path.lua` | Keep unchanged. |
| `lua/libs/compositors/chat_bridge.lua` | Keep unchanged. |
| `lua/libs/generic-provider/init.lua` | Keep unchanged. |
| `lua/libs/generic-tool/init.lua` | Keep unchanged. |
| `lua/libs/lead-workflow/init.lua` | Keep unchanged. |
| `lua/libs/lead-workflow/role.lua` | Keep unchanged. |
| `lua/libs/mag-workspace/init.lua` | Keep unchanged. |
| `lua/nefor-pm/README.md` | Keep unchanged. |
| `mag/book/02. nefor/02. Graphs as Library Data.md` | Keep unchanged. |
| `plugins/mag/Cargo.toml` | Keep unchanged. |
| `plugins/mag/docs/patterns.md` | Keep and update: Point at the migrated dynamic task program. |
| `plugins/mag/lua/mag-kernel/factories/run-tool.lua` | Keep unchanged. |
| `plugins/mag/lua/mag-kernel/factories/sink.lua` | Keep unchanged. |
| `plugins/mag/lua/mag-kernel/factories/tool-result.lua` | Keep unchanged. |
| `plugins/mag/src/kernel.rs` | Keep unchanged. |
| `plugins/mag/src/runtime.rs` | Keep unchanged. |
| `plugins/mag/tests/acceptance.rs` | Keep unchanged. |
| `plugins/mag/tests/chatgpt_tools_e2e.rs` | Keep unchanged. |
| `plugins/mag/tests/compaction_bridge.rs` | Keep unchanged. |
| `plugins/mag/tests/fixtures/dynamic-operations-current-behavior.json` | Keep and update: Point at the migrated dynamic task program. |
| `plugins/mag/tests/lead_turn.rs` | Keep and update: Run the seed lead with a model snapshot; load demos from test fixtures. |
| `plugins/mag/tests/mag_corpus.rs` | Keep and update: Use the seed prompt source directory and relocated invalid MAG fixtures. |
| `plugins/mag/tests/mag_plugin_default.rs` | Keep unchanged. |
| `plugins/mag/tests/mag_plugin_full.rs` | Keep unchanged. |
| `plugins/mag/tests/structured_provider_e2e.rs` | Keep unchanged. |
| `plugins/nefor-tui/Cargo.toml` | Keep unchanged. |
| `plugins/nefor-tui/README.md` | Keep and update: Remove the old plan-gate description; retain queue evidence. |
| `plugins/nefor-tui/src/lua_host.rs` | Keep unchanged. |
| `plugins/nefor-tui/src/main.rs` | Keep unchanged. |
| `plugins/nefor-tui/tests/chat_test.rs` | Keep unchanged. |
| `plugins/openai-provider/src/config.rs` | Keep unchanged. |
| `plugins/openai-provider/src/main.rs` | Keep unchanged. |
| `plugins/tool-gate/README.md` | Keep unchanged. |
| `plugins/tool-gate/src/main.rs` | Keep unchanged. |
| `tests/fixtures/chat-controller-differential.lua` | Keep unchanged. |
| `tests/flows/run.ts` | Keep unchanged (reserved scenario/runner). |
| `tests/lua/chat/context_bar_test.lua` | Keep unchanged. |
| `tests/lua/lead-workflow/role_test.lua` | Keep unchanged. |
| `tests/lua/lead-workflow/workflow_test.lua` | Keep unchanged. |
| `tests/support/tui_chat.rs` | Keep unchanged. |
| `tests/tui/example-initial-prompt.json` | Keep unchanged (reserved scenario/runner). |
| `tools/bundle-release.sh` | Keep unchanged. |
| `tools/runtime-package-tests.py` | Keep unchanged. |
| `tools/stage-tui-local-package.ts` | Keep unchanged. |
| `tools/test-release-bundle.sh` | Keep unchanged. |

The two files of the retired development composition are **deleted**. Other
references to that composition were removed from the CLI reference, shared CLI
README, example distribution guide, and agentic-loop comment. The nine invalid
MAG sources and their diagnostic expectations were moved to
`plugins/mag/tests/fixtures/invalid/`; the three demo programs removed by the
seed were recovered as `plugins/mag/tests/fixtures/lead-turn/`. None are
installed with the example.
