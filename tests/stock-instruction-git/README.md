# Stock standalone instruction scope

The focused `test-stock-instruction-git` recipe takes a directory of matching
binaries, the actual pinned `da 0.3.0` executable and a prepared native Lua
library tree. Build the Lua-free `nefor-private-broker`, the
`nefor-private-executor` and `nefor` with the `private-executor` feature, and the
headless plugins from this checkout. Use locked offline builds. Run the recipe
on Apple Silicon macOS.

The witness stages the unmodified stock composition, verifies locally prepared
material, and boots the real broker and executor under a no-IP profile. A stdio
tap counts actual Git requests and selectively withholds one kind of reply in
the deadline cases. It checks ordinary, linked and explicit worktree
roots, completed non-Git fallback, and refusal on a Git error. The live mock
turn checks instruction reminder ordering and a subfolders discovery without
its own Git request. Failure cases must exit nonzero without a session journal
or a retried Git request.

This is not an installer or interactive TUI acceptance run.
