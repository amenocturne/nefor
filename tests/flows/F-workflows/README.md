# Workflow results

The inline `pwd` and directory-listing cases run in both frontends. The listing
uses the public `edge_into` to route the real `ls` result from the named
`listing` output to the named `report` input as `Right`. The mock only formats
the answer after receiving that result with a successful process exit.
The slow case needs the TUI to observe the receipt and the separate answer
after the lead is idle; the CLI prints one settled response per invocation.

The first response to each MAG submission allows 20 seconds for debug-build
compilation and execution or receipt delivery. On a fresh data root the `pwd`
response alone took 9.54 seconds. This budget does not change the product's
3-second completion grace or the fixture's 5-second process delay: the fast
cases still require completed results, the slow case still requires an
executing receipt, and the wait for the separate result remains 10 seconds.

The TUI also keeps the session open to check three lifecycle cases:

- **F-workflows-04:** After both inline answers and a real detached result,
  the mock checks that neither inline workflow appeared as a deferred result
  in its provider requests. The detached result is a positive control for
  the notification path, not a fixed observation sleep.
- **F-workflows-09:** A worker starts a child graph. The child writes a ready
  marker and waits for a release file. Before terminating, the driver waits
  for both that marker and one from a second `mag-apply` ordered after
  the worker's `mag-await` at the same tool source. Child readiness alone
  can occur while the first `mag-apply` is still pending. The mock releases
  the child only after `mag-terminate` confirms that the parent stopped. A
  second child node must then write the finished marker, so a shell left
  running after cancellation cannot satisfy the check by itself.
- **F-workflows-13:** A worker drafts a valid JSON record with the wrong field
  type, gets a validation rejection, edits the draft, and submits it. The lead
  renders the corrected integer from the workflow result.
