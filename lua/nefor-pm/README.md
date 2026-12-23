# nefor-pm

nefor-pm is nefor's package manager: a plain Lua library, like any other in
`lua/`, that a config runs before anything else so it can install and find its
packages. It is bootstrapped the way lazy.nvim is: the config clones nefor at a
pinned commit into its data directory if that checkout is missing (or uses a
local nefor checkout it names), then loads `lua/nefor-pm/init.lua` from it with
`loadfile`, because nothing is requirable yet. The example agent's
`runtime/packages.lua` does exactly that. `host.lua` here is what it passes as `host`.
nefor-pm has no engine version policy, no lock file and no native Lua
dependencies: the pins in the config are the whole record of what is installed.

The caller chooses an absolute install root and supplies an ordered list of
specs. Every spec requires a non-empty `name` stable for that package. A spec
is either a local directory (`path`, absolute), used as it is without Git, a
pin, or a build, or a Git spec. nefor-pm has no modes: which kind each
package gets is the caller's choice. A Git spec also requires `repo` and
`pin = { kind = "commit" | "tag", value = ... }`. Commits must be full object
IDs; tags resolve in `refs/tags/` only. A commit must be available in a normal
clone of the repository. Specs are trusted: the caller chooses a name suitable
for use as a directory under the install root. The installed directory is keyed
by name and pin; changing the pin selects a different directory, and returning
to an installed pin reuses it without updating. Moving a tag does not update an
existing install. Install roots are caller-owned; concurrent changes
to the same install are not coordinated here.

An optional `build` is either argv (for example, to execute a file shipped by
that package) or a function `(checkout, run)` returning `true` or `nil, cause`.
It runs before the checkout is renamed out of staging, so build outputs must
survive that rename. A reported Git or build failure leaves no cached install.

The module returns one function taking `(root, specs, host)`. `host.run(argv,
cwd)` returns a captured process result with `code`, `stdout`, and `stderr`, or
`nil, cause` on launch failure. `host.fs.kind(path)` returns `directory`,
`missing`, or `other`; `stage(parent)` creates the parent as needed and returns
an empty temporary sibling of the install destination. `rename` and
`remove_tree` return `true` on success. Filesystem errors return `nil, cause`.
`host.progress(line)` receives plain lines only when an install or build starts.
Cached installs and local directories are quiet. Successful loads return
the selected paths and existing `lua`, `bin`, and `mag` directories in spec
order; the caller decides how to use them. Failures return
`nil, { code, message }`. The code identifies the failure category (`spec`,
`path`, `filesystem`, `git`, or `build`); the message includes the package when
known, the failed operation, and the cause, including any captured command
output. A missing name or Git pin returns a `spec` error without raising.
