# mag (plugin)

Hosts the MAG runtime: compiles `.mag` programs (via the [MAG compiler](https://github.com/amenocturne/mag) pinned in [Cargo.toml](../../Cargo.toml)) into
immutable versioned inline envelopes and runs them as constellations of
lightweight in-memory actors. A program can include workers that run once
per item of a runtime list. The lead writes tiny MAG programs ad-hoc during sessions; this plugin turns them into
running workflows.

## From a config

Give [nefor-pm](../nefor-pm/lua/nefor-pm/init.lua) both the nefor repository for its
[JSON lines client](../../lua/libs/json-lines-plugin/init.lua) and the folder
`plugins/mag` in the same repository. The program comes with nefor, beside the engine.
The [Lua client](lua/mag-plugin/init.lua) takes a path to the config's node declarations.
For a workflow with only structural nodes, this file contains `[]`.

```lua
local bin = nefor.engine.executable():match("^(.*)/")
local mag = assert(require("mag-plugin").start {
  program = bin .. "/mag-plugin", nodes = NEFOR_CONFIG_DIR .. "/nodes.json",
  on_message = function(body) print(body.kind, body.in_reply_to) end,
})
assert(mag.tell("reader", { kind = "mag.ping", id = "ping" }))
```

The program announces itself with `mag.hello`. The answer to the ping is `mag.pong`
with `in_reply_to = "ping"`. The [standalone test](tests/client.lua) compiles and
runs a workflow. For tools, `tool_gate` names the gate and `file_tool_source` names
the source that runs approved file calls.

The [example](../../examples/nefor-agent/nodes/mag_process.lua) uses `new` to start
the program with its other actors. It decides which messages go on the bus and
which stay private. Its [packages](../../examples/nefor-agent/config/packages.lua)
load `mag-plugin` from the local nefor checkout during development or from the
commit that built nefor when installed. The plugin includes MAG’s core modules and the language guide.
The config supplies the folders of Nefor and application modules.

## Kernel

`src/service.rs` is the list of messages the program takes and what it does with
each. A program is read by `src/program.rs` and checked by `src/check.rs`; `src/run.rs`
and `src/run/routing.rs` are one run of it. The program runs the structural nodes itself (`src/structural.rs`, declared in
`src/structural-nodes.json`); a node whose declaration names `run.send` runs in a
config actor. Supply these declarations with `--nodes <path>`.
The plugin sends each firing to the declared message kind and routes the
outputs from the matching `graph.node.done`.

## Docs

- [Writing workflows](docs/workflows/README.md) — compose and run nodes with the [workflow library](lib/)
- [../../docs/architecture.md](../../docs/architecture.md) — the way from a prompt to its answer, and which file does what
- [docs/actor-model.md](docs/actor-model.md) — actors, factories, lifecycle, contracts
- [docs/ir.md](docs/ir.md) — the program envelope, runs, firing
- [docs/lowering.md](docs/lowering.md) — MAG graph libraries → program: edges into routes, namespacing, shell defaults
- [docs/patterns.md](docs/patterns.md) — canonical shipped shapes for MAG programs (dependencies, joins, cycles, failure repair, fanout/timeouts)

## Asking the compiler

The language guide is the `guide` field of `mag.hello`. To look up a library
declaration before writing a workflow, send a request like this one.

```json
{
  "kind": "mag.inspect",
  "id": "question-1",
  "scope": "libraries",
  "module_roots": ["/installed/nefor/plugins/mag/lib"],
  "query": "doc",
  "target": "nefor.Node"
}
```

The reply is `mag.inspected` with `in_reply_to` and `answer`, or `mag.error`.
For a module name, `browse` lists declarations and `source` gives the original
source. For a qualified name, `doc` follows aliases to their definitions.

Use `scope: "files"` with `source_dir` for the same roots as `mag.load`, or
`scope: "project"` with `project_root` to include the manifest’s roots as in
`mag.build`. Both accept `inputs` and two more queries targeting a relative
`.mag` file. The answer to `type` includes the inferred `bindings` and the
final expression’s `type`, if present. The answer to `eval` also includes its
JSON `value`. Each question reads the current files. It neither builds a
cached artifact nor starts a workflow.

## Explicit project builds

`mag.load` remains the cold, manifest-free compile request. `mag.build` is an
additive opt-in request; neither request starts actors. Both reply with
`mag.loaded` or `mag.error`, correlated by `in_reply_to` to the request `id`.

```json
{
  "kind": "mag.build",
  "id": "compile-1",
  "project_root": "/installed/config",
  "entry": "mag/lead.mag",
  "module_roots": ["/installed/nefor/plugins/mag/lib", "mag/lib"],
  "cache_dir": "/writable/data/mag/cache",
  "no_cache": false
}
```

Project and cache roots must be explicit absolute paths. Entry must be nonempty
and relative, without `..` components. Extra module roots are optional ordered
nonempty paths; relative roots are anchored to the project. Shared compiler
preparation reads exactly `project_root/mag.toml` and constructs roots in order:
project, manifest roots, request roots (duplicates retained). Missing or invalid
manifests fail normally. No parent discovery or source staging occurs.

Either request can have `"inputs"`, an object. A program reads one of them with
`host_input("name", type_tag<Int>())`, and doesn't compile when it isn't there or has another
type. They count for the cache: with other inputs a program is compiled again.

With `"keep": true`, on either request, MAG holds the compiled program for as long as
the process runs and `mag.loaded` carries its `hash` without the artifact; `mag.execute`
then takes `"kept": "<hash>"` in place of `artifact`.

Otherwise `mag.loaded` carries `artifact`, `hash` and `factory_approvals`, which
describe what the nodes of each type can do.

The compiled file can also contain the pair that `nefor.preview.preview`
produces. Its `executable` is the ordinary program envelope and `preview` is
a list of strings. The plugin checks and hashes the executable alone.
Unless `keep` is set, `mag.loaded` returns the executable as `artifact` and
the author's text as `preview`. Only the executable goes to `mag.execute`.

Build replies additionally include cache information.

```json
{
  "build": {
    "status": "hit",
    "lookup_duration_ns": 123,
    "publication_duration_ns": 0
  }
}
```

Status is `hit`, `miss`, `bypass`, or `unavailable`. `no_cache` defaults false;
true bypasses both lookup and publication. Unavailable identity disables caching;
failed storage lookup/publication instead reports `miss` and preserves successful
cold compilation. Diagnostics are outside the artifact and never affect its hash.
Errors retain the existing error reply shape, without build diagnostics.

Every build takes the factory contracts from the declarations MAG was started with,
with their object keys sorted, so that equal contracts are equal bytes. The cache identity includes this
complete host input, original project root, relative entry, effective ordered
roots, manifest version, compiler options, and bytes of the running **mag-plugin**
executable. Live execution model snapshots are not compile inputs. Cache placement
is not identity; storage can persist independently of read-only installed source.

Hits decode the exact successful compiler bytes with a depth-safe JSON Value parser and
then go through the same check as cold loads and misses. A compiler success can be
cached even when Nefor rejects its envelope. A hit is never proof of current kernel
acceptance. Corrupt records fall back to compilation. No execution state, model
snapshot, source environment, or failure is retained in this cache. Deleting cache/source after loading does
not dispose an artifact.

## Lines

MAG speaks JSON lines with its owning actor
(`examples/nefor-agent/nodes/mag_process.lua` in the example config). It first writes
`{"ready":true}`, then `mag.hello` with the language guide, node contracts and approvals.
Each line it reads is one bus message and its sender,
`{"from": "<sender>", "body": {"kind": ..., ...}}`; each line it writes is the body of
one message, which the actor publishes as sent by MAG. The message kinds are the bus kinds (`mag.execute`,
`mag.run_result`, `tool.result`, ...). Lines have no size limit. A line of another shape
is logged and skipped. At EOF on stdin MAG ends its live runs as killed, writes their
`mag.run_result`, and exits.

Kernel bus emissions carry explicit run identity, not identity parsed from actor
names. If the writer closes, the plugin tears down local kernel authority and
exits; downstream owners must reconcile accepted work as unknown.

## Principles

**Keep MAG independent.** MAG constructs typed data, Nefor's libraries describe
graphs and this plugin executes them. Configs supply node implementations and
product choices; importing a general graph mechanism must not require an
agent's settings. Could you run a shell workflow without supplying a model or a
tool catalog?

**Build agents from ordinary nodes.** Try existing nodes and edges before
adding a primitive. A subgraph exposes typed inputs and a result like any other
node, keeps each instance's state private and makes clear when a loop revisits
an instance versus starting a fresh one.

**Judge effects by what runs.** Keep the tool a model sees separate from the
action that performs the work. Base approval on the operations the compiled
workflow can perform, not its name or preview. Composing or delegating work
cannot widen its permissions.
