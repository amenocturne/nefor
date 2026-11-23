# Workflow results

The inline `pwd` and directory-listing cases run in both frontends.
The slow case needs the TUI to observe the receipt and the separate answer
after the lead is idle; the CLI prints one settled response per invocation.

The first response to each MAG submission allows 20 seconds for debug-build
compilation and execution or receipt delivery. On a fresh data root the `pwd`
response alone took 9.54 seconds. This budget does not change the product's
3-second completion grace or the fixture's 5-second process delay: the fast
cases still require completed results, the slow case still requires an
executing receipt, and the wait for the separate result remains 10 seconds.
