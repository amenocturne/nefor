# Workflow results

A worker is done when it answers without tool calls and no workflow it started
is still running. Otherwise the answer is not its result: it does nothing until
a workflow ends, and that result starts its next turn. A quick workflow returns
its result in `mag-apply` alone; a longer one returns a receipt, then its
result once, also when it failed or was stopped. The lead never ends.

`waiting-worker` (F-workflows-08) shows that on screen: the worker answers while
its workflow is held, the sidebar says that it waits and the inspector for what, and only the answer it gives
after the workflow's result reaches the lead.

The inline `pwd` and directory-listing cases run in both frontends. The listing
uses the public `edge_into` to route the real `ls` result from the named
`listing` output to the named `report` input as `Right`. The mock only formats
the answer after receiving that result with a successful process exit.
The delayed command waits for a release file. The TUI fixture creates it only
after the provider completes `Still running:` and the lead's turn ends (`mag.host.outcome`).
The detached result must now wake the idle lead without another user prompt.
The CLI prints one settled response per invocation, so only the TUI runs this case.

The first response allows 20 seconds for compilation and execution or receipt
delivery. The product’s three-second grace period is unchanged. The TUI waits
up to 10 seconds for the separate answer.

The TUI also keeps the session open to check three lifecycle cases:

- **F-workflows-04:** After both inline answers and a real detached result,
  the mock checks that neither inline workflow appeared as a deferred result
  in its provider requests. The detached result is a positive control for
  the notification path, not a fixed observation sleep.
- **F-workflows-09:** A worker starts a child graph. The child writes a ready
  marker and waits for a release file. Before terminating, the driver waits
  for both that marker and one written by the mock when the worker sees
  the child's executing receipt and answers without tools. Child readiness
  alone can precede the receipt. The mock releases
  the child only after `mag-terminate` confirms that the parent stopped. A
  second child node must then write the finished marker, so a shell left
  running after cancellation cannot satisfy the check by itself.
- **F-workflows-13:** A worker drafts a valid JSON record with the wrong field
  type, gets a validation rejection, edits the draft, and submits it. The lead
  renders the corrected integer from the workflow result.

The `live-look` scenario covers **F-workflows-16**: one agent writes its answer
in two halves. The mock holds the second until the terminal is resized, and the
driver resizes it once the inspector shows the first while the agent works.
