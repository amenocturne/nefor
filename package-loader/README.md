# Git package loader (unpublished)

The starter still uses the old loader. This directory is not bundled as
runtime Lua; the next integration step should wire this loader and remove the
old path together. There is no compatibility API.

The caller chooses an absolute install root, supplies an ordered list of specs,
and resolves any development preference to an absolute checkout path (`dev`).
A selected development directory is used as-is, without Git or a build. A Git
spec uses a package `name` (stable for that repository), `repo`, and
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

The private `load.lua` entry point takes `(root, specs, host)`. `host.run(argv,
cwd)` returns a captured process result with `code`, `stdout`, and `stderr`, or
`nil, cause` on launch failure. `host.fs.kind(path)` returns `directory`,
`missing`, or `other`; `stage(parent)` creates the parent as needed and returns
an empty temporary sibling of the install destination. `rename` and
`remove_tree` return `true` on success. Filesystem errors return `nil, cause`.
`host.progress(line)` decides where plain lines go. Successful loads return the
selected paths and existing `lua`, `bin`, and `mag` directories in spec order;
the caller decides how to use them. Failures return `nil, error` with the
package, operation, and underlying detail.
