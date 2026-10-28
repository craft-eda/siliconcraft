---
title: Concepts
description: Session, steps and flows, checkpoints and resume, codes and severities, libraries.
requires: getting-started
sidebar:
  order: 2
---

The terms are defined in the [glossary](/reference/glossary/). This page shows how they fit together.

## Session

A session is an open design with its single writer, its snapshots and its job system. A command runs inside a session. `sc flow run` opens one session for the whole flow, so a design built by one step is there for the next. Any other `sc` command opens its own session with an empty design and ends with it.

Reading and writing are separate:

- A snapshot is an immutable, consistent view of the design at one epoch. Any number of readers can hold one.
- A transaction collects the changes of one mutating command. Committing it publishes a new epoch and one journal group. The journal can undo and redo a group.

A query command only reads. A mutation command changes the design in one transaction. See [sc-db](/crates/sc-db/).

## Steps and flows

A command is a registered operation with typed parameters. The [registry](/reference/sc/) is the single table of commands, and the command line is generated from it.

A step is a command with parameters, knob overrides and an enable switch. A flow is a tree of steps, written as a flow file. Each step reads one input: the output of the previous step, or the step named by `after`. File order is a valid run order. A disabled step passes its input through.

Each command declares the design facts it requires, provides and invalidates, for example `netlist` or `placed`. Before any step runs, `prepare` walks the flow and rejects one in which a step would run without a fact it requires (`APP0701`). See [step contracts](/design/tools-and-ui/step-contracts/).

## Knobs, provenance and step hashes

A knob is a typed, documented tuning parameter with a range, a default and a stability tier. The [knob reference](/reference/knobs/) lists them. Each default has a provenance: a citation, a measurement or `proposed`.

A semantic knob can change results. A non-semantic knob cannot (threads, budgets). Knobs are set in the `[knobs]` table of a flow file, per step, or with `--set NAME=VALUE`.

The hash of a step covers the hash of its input, the schema version, the command, the step path and the step key: the semantic knobs the command declares, `run.seed`, `diag.*`, the parameters, the hooks and the digests of the input files. It does not cover the tool version or the non-semantic knobs. See [flows and step hashes](/design/tools-and-ui/flows-and-step-hashes/).

## Checkpoints and resume

A checkpoint is a canonical, hashed, versioned serialisation of the design at one epoch. A run writes one per step into its run directory. A step that does not change the design writes a small alias instead.

`--from <step> --input-run <dir>` starts a run at a step from the checkpoint of an earlier run. Before anything is written, the resume checks:

- The hash of the stored checkpoint equals the hash computed for the flow now (`APP0602`). A changed knob, parameter, input file or step path fails here.
- The facts in the checkpoint equal the facts derived from the flow (`APP0704`).
- A checkpoint from another tool build is a note, and an error under `--hermetic` (note `APP0603`, error `APP0605`).

A resumed run gives the same design at every step as the continuous run. It always writes a new run directory. See [run directory and resume](/design/tools-and-ui/run-directory-and-resume/) and the [checkpoint format](/reference/checkpoint-format/).

## Codes and severities

Every diagnostic has a stable code, a severity (`error`, `warning` or `note`), the step path and the epoch. The prefix names the area: `DEF`, `LIB`, `APP` and so on. `sc explain <code>` prints the explanation, and the [code reference](/reference/codes/) lists all of them. One code has one meaning, and the last sentence of its explanation is its severity.

Two knobs change severities. `diag.deny_warnings` turns every warning into an error. `diag.policy` sets `allow`, `warn` or `deny` per code; errors stay errors. This flow file turns the note `DEF0212` into an error, and the run stops at `write_def`.

```toml write title="out/policy.toml"
[knobs]
diag.policy = { DEF0212 = "deny" }

[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "place"
command = "io.read_placed_def"
params = { def = "crates/sc-io/testdata/def/sky130_flat.def" }

[[step]]
path = "write_def"
command = "io.write_def"
params = { out = "out/p.def", def_version = "5.8" }
```

Save it as `out/policy.toml` and run it. It uses `out/hd.sclib` from [Getting started](/guide/getting-started/):

```sh run exit=1
target/debug/sc flow run out/policy.toml --run-dir out/run-policy
```

```text out
step load
step load: ok
step netlist
step netlist: ok
step place
step place: ok
step write_def
error[DEF0212]: bus declarations are not written, the bits are written as `name[bit]` (2 times)
step write_def: failed
```

The same events go to `events.jsonl` in the run directory, and `--sarif <file>` writes them as a SARIF log. A reader also folds repeated notes of one kind into one diagnostic with a count, as in `(2 times)` above.

## Libraries

A compiled library (`.sclib`) is built once from Liberty and LEF by `lib.build`, then loaded by `lib.load`. It is immutable and has two hashes:

- The input hash is the build cache key. It covers the input files, the build knobs and the tool build id.
- The body digest is the identity of the library. Designs and checkpoint hashes name a library by it. The same bytes give the same digest across tool builds.

A library set is the libraries a design uses for one corner, named by their body digests. A design takes one library set and one netlist. A Bookshelf design has no cell library, so `io.read_bookshelf` builds a synthetic library from its masters. See [library identity](/design/library-and-delay/library-identity/), [library sets](/design/library-and-delay/library-sets/) and [sc-libbuild](/crates/sc-libbuild/).
