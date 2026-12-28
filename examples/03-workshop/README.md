# The Last Laugh · Workshop

The [password doorman](../02-doorman/doormen/password.lua) opens the door for
“swordfishing”. We need a better rule. How will we know when we have one?

Run this from the Nefor checkout. The command builds the programs and sets
the [paths](#starting-without-just) for you.

```sh
just run-example 03-workshop
```

The two agents follow a script, so you need no account. Watch the second
proposal. The reviewer approves it. A visitor still gets in with “swordfishing”.
Bash exits with 1 and the same implementer gets the failed test.

```text
ticket → implementer → reviewer → visitors → passed
             ↑            │          │
             └── work ────┴──────────┘
```

## Take the reviewer's chair

```sh
just run-example 03-workshop you
```

Type `yes` to approve a proposal or explain your objection. Try approving
everything. Your approval sends a rule to the visitors. Only their check
can pass it. The scripted implementer tries the same three ideas in order
and hears your feedback before each revision.

An objection and a failed check each cost one retry. Try
`just run-example 03-workshop scripted 1` to spend the last retry on the first
objection. The next failure ends the run with `Stuck` and a nonzero exit.

## Follow the work

1. [The graph](main.mag) says who gets what. Nefor's MAG library supplies
   `Node`, imported here as `Reasoner`, and `derive`, which connects the
   steps by their types. Move `checks` before `reviewer` in the call to
   `derive`. The visitor test still needs `Verdict.Approved`, so it still
   waits for the reviewer.
2. [The handlers](handlers.lua) are the two things this workshop knows how
   to do. As in Doorman, you can change who answers without changing
   the graph. The proposal is two switches. [The Bash script](visitors.sh)
   chooses how to test them. Add a visitor and see which rules survive.
3. [The host](host.lua) gives Nefor's MAG plugin the program and
   [the node declarations](nodes.json). The plugin announces the factories
   it can run, and the host passes them to `main.mag` by name. Each time a
   reasoner needs to act, the plugin asks Lua and waits for the answer.

This works on sample visitors in memory. It leaves the real doorman alone.
The host compiles local examples and their trusted templates. It is not a
sandbox for arbitrary MAG source.

## Starting without just

To run [start.sh](start.sh) directly after the build, set the paths from
the root of the checkout and choose a data folder.

```sh
export NEFOR_DEV_DIR="$PWD"
export NEFOR_CONFIG_DIR="$PWD/examples/03-workshop"
export NEFOR_DATA_DIR="$PWD/tmp/workshop"
export PATH="$PWD/target/debug:$PATH"
"$NEFOR_CONFIG_DIR/start.sh"
```

The MAG plugin includes the core language modules. Nefor’s workflow modules
live in [plugins/mag/lib](../../plugins/mag/lib).
The host loads plugins from `NEFOR_DEV_DIR`. If a folder such as
`plugins/mag` is missing, `nefor-pm` names the missing path and startup stops.
