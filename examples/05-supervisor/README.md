# The Last Laugh · Supervisor

The [manager](../04-manager/main.mag) hires help. Each call costs the club money.
What if the manager could change its own workflow to spend less?

```sh
just run-example 05-supervisor
```

The conversation is scripted. The decision is yours. Read the proposed MAG
program and try both answers on separate runs.

- Type `no`. The original manager takes both orders and uses all six calls.
- Type `yes`. The new manager remembers Vera. Asking the doorman where to
  seat her costs a call too. The next order reaches the limit in
  [the new graph](guarded.mag) and gets a closing message without a model call.

Try changing `limit: 5` to `limit: 3`. There’s enough left to ask for help,
but the doorman would be call four. Even a child can’t spend that call.

## Who can change what?

[The supervisor](main.mag) starts the original manager. For the first turn,
its single tool, `mag(program)`, hands the supervisor a proposal. Once that
turn finishes, the user node shows you the exact source. Only `yes` sends it
to the next turn. If it can’t start, the original manager gets the order.

[The config](init.lua) keeps one conversation and one count across turns in
the same engine. The manager gets a fresh MAG run each turn. The proposed
graph adds a usage check before the agent. The config also checks the count
at every model call, since one turn can start several more agents.

The supervisor's user node is unavailable to those agents. The demo uses
[scripted calls](mock.lua) and trusted local MAG programs. It measures
calls, not money or subscription usage.
