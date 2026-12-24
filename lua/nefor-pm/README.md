# nefor-pm

nefor-pm installs the packages a config names, each at a fixed commit or tag. A config
runs it before anything else. Nothing can be required yet at that time, so the config clones
nefor itself, or uses a checkout, and loads `lua/nefor-pm/init.lua` from it with
`loadfile`. The example agent's
[`runtime/packages.lua`](../../examples/nefor-agent/runtime/packages.lua) does that;
[`host.lua`](host.lua) is what it passes as `host`. There is no lock file: the config's list is
the whole record of what is installed.

For a small config there is a shorter one with the same name,
[`plugins/nefor-pm`](../../plugins/nefor-pm/lua/nefor-pm/init.lua).
[`examples/doorman/plugins.lua`](../../examples/doorman/plugins.lua) shows how to use it.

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
