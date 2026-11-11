---
title: Getting started
description: Build the sc tool, compile a library, run a small flow and read the run directory.
sidebar:
  order: 1
---

This page builds `sc`, compiles a cell library, runs a flow on the test data of the repository and looks at what the run wrote. Run every command from the repository root.

## Build

All tools come from the Nix flake. Enter the shell once, or prefix single commands with `nix develop -c`:

```sh
nix develop
cargo build -p sc-cli
```

The binary is `target/debug/sc`. `sc --help` lists the command groups, and the [command reference](/reference/sc/) lists every command and option. `sc help <command>` prints the full help of a command, with its options, knobs, facts, diagnostics and examples, and `sc help knob <name>` that of a knob; the [commands](/reference/commands/) have a page each. The examples below write into `out/`:

```sh run
mkdir -p out
```

## Compile the library

The flake provides the sky130 high-density files in `$SC_SKY130_HD`. `lib.build` turns the Liberty file, the technology LEF and the cell LEFs into a compiled library, a `.sclib` file:

```sh run
HD=$SC_SKY130_HD
target/debug/sc lib build \
  --liberty $HD/sky130_fd_sc_hd__tt_025C_1v80.lib \
  --tech-lef $HD/sky130_fd_sc_hd__nom.tlef \
  --cell-lefs $HD/cells/*.lef \
  --out out/hd.sclib 2>out/lib-build.log
```

```json out
{
  "digest": "blake3:284695db4305567350c27f003450b821aef81669b0d92e9603baf8ef436e2012",
  "input_hash": "<hash>",
  "out": "out/hd.sclib"
}
```

The `input_hash` covers the build id of the tool, so it differs between builds and the page shows `<hash>`. The result goes to standard output. Diagnostics go to standard error, here to `out/lib-build.log`: notes about Liberty settings the reader ignores. The `digest` is the identity of the library; see [Concepts](/guide/concepts/#libraries).

## Write a flow file

A command that changes a design needs a design, and a design lives in one process. A single `sc` command starts with an empty design, so a sequence of commands is a flow: a TOML file with one `[[step]]` per command. This flow loads the library, reads a netlist, its placement and constraints, counts the design and writes it back:

```toml write title="out/flow.toml"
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
path = "constraints"
command = "io.read_sdc"
params = { files = ["crates/sc-io/testdata/sdc/example.sdc"] }

[[step]]
path = "stats"
command = "db.stats"

[[step]]
path = "write_def"
command = "io.write_def"
params = { out = "out/flat.def", def_version = "5.8" }

[[step]]
path = "write_verilog"
command = "io.write_verilog"
params = { out = "out/flat.v", hierarchy = "stored" }
```

Save it as `out/flow.toml`. The fields are in the [flow file reference](/reference/flow-file/). The parameters of each command are in the [command reference](/reference/sc/).

## Run it

```sh run
target/debug/sc run out/flow.toml --run-dir out/run1
```

```text out
✓ load
✓ netlist
✓ place
✓ constraints
warning[SDC0019]: crates/sc-io/testdata/sdc/example.sdc:38: set_driving_cell names library cell `BUF_X2`, but no loaded library has it
    ,-[ crates/sc-io/testdata/sdc/example.sdc:38:1 ]
    |
 38 | set_driving_cell -lib_cell BUF_X2 -library lib -pin Z -from_pin A -rise -min -input_transition_rise 0.1 -input_transition_fall 0.2 [get_ports din*]
    | ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^|^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^  
    |                                                                          `--------------------------------------------------------------------------- here
----'
warning[SDC0019]: crates/sc-io/testdata/sdc/example.sdc:39: set_driving_cell names library cell `BUF_X4`, but no loaded library has it
    ,-[ crates/sc-io/testdata/sdc/example.sdc:39:1 ]
    |
 39 | set_driving_cell -lib_cell BUF_X4 -fall -max [get_ports rst]
    | ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^|^^^^^^^^^^^^^^^^^^^^^^^^^^^^^  
    |                               `------------------------------- here
----'
✓ stats
✓ write_def
note[DEF0212]: bus declarations are not written, the bits are written as `name[bit]` (2 times)
✓ write_verilog
```

The run wrote `out/flat.def` and `out/flat.v`. `sc explain` shows what a code means:

```sh run
target/debug/sc explain DEF0212
```

```text out
DEF0212: bus declarations not written

The design declares bus ranges. DEF has no bus declaration, so the writer writes the bits only, as `name[bit]`. One note, with a count. Severity: note.
```

## Look at the run directory

```sh run
ls out/run1 out/run1/checkpoints
```

```text out
out/run1:
checkpoints
config.local
config.lock
events.jsonl
live.jsonl
metrics.parquet
phases.json
report
work

out/run1/checkpoints:
constraints.sckpt
load.sckpt
netlist.sckpt
place.sckpt
stats.alias
write_def.alias
write_verilog.alias
```

- `config.lock` holds the semantic knobs, the identity of the tool, and for each step its hash and the digests of its input files.
- `config.local` holds the knobs that do not change results, such as the thread count.
- `events.jsonl` has one line per step start, step end and diagnostic.
- `checkpoints/` has one file per step. A step that does not change the design (`stats`, and the two writers) gets a small `.alias` file instead of a copy of the design.

The layout is in the [run directory reference](/reference/run-directory/), and the file formats are in [config files](/reference/config-files/), [events](/reference/events/) and [checkpoint format](/reference/checkpoint-format/).

## Resume a run

A run can start at any step from the checkpoint of an earlier run. This writes the two files again without reading the inputs:

```sh run
target/debug/sc run out/flow.toml --from write_def --input-run out/run1 --run-dir out/run2
```

```text out
✓ write_def
note[DEF0212]: bus declarations are not written, the bits are written as `name[bit]` (2 times)
✓ write_verilog
```

`--to <step>` stops after a step. A resume is refused when something that the earlier steps depend on has changed. A new seed changes every step hash:

```sh run exit=1
target/debug/sc run out/flow.toml --from write_def --input-run out/run1 --set run.seed=2 --run-dir out/run4
```

```text out
error[APP0602]: the stored checkpoint for step `stats` has hash 82697aabe61f512ade63061462993ab987d058ea897c5b30af75512851c5aad3, expected 3fa1dcaabb2bb0104a4ba782e0996a636c4a32fa962737b09ff34fbc9121cdde: a knob, param, input file or the step path changed
```

Nothing is written for a refused resume. Read on in [Concepts](/guide/concepts/).
