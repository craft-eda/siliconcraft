---
title: Writing pass tests
description: How to test a pass on IR text with a case file, CHECK lines, a function check and a mutation.
---

A pass is tested on IR text: one small file holds the input, the pipeline to run and the lines the printed result must hold. The test builds the crate of the pass and the text tools only, never `sc-app` or a whole flow. The design page [Pass tests](/design/platform/pass-tests/) gives the reasons and the measured times.

## When to write one

A new or changed pass adds cases. Each rule of a pass has a positive case (the rule fires and the text shows it) and a negative case (the rule must not fire). A test that runs a whole flow is kept only as a smoke test of an area: one or a few per area, to show that the commands still run together.

## Where cases live

A case is a file under `tests/passes/` of the crate that owns the pass, in a folder named after the pass. `.sw` holds Word IR text and `.sb` Bit IR text. A `.sw` case whose `RUN:` line has `lower` runs across IRs and prints the Bit IR (`word(lower)`, or `word(lower),bit(dce)`); a `.sb` case with `clock_gating` runs with the library set. Both read the sky130 library set, which the runner builds only for a case that needs it, so the other cases stay fast. A `.sb` case with `logic_opt{recipes=1}` runs the native engine; one with `techmap` maps the Bit IR to the cells of that library set and prints the netlist (`sc.netlist 1`, the Verilog of the writer) followed by the notes of the mapping as `// SYN0421: ...` lines, so a `CHECK` line can name a note (the function check of a map is the read-back proof of the pass, which runs in every case; its options are `scan`, `exclude`, `dont_use`, `multi_output`). A `.sn` case is a netlist: with library lines (`liberty`, `tech_lef`, `cell_lef`, paths relative to the case) it reads its own files; without them it reads the sky130 library set, and `netlist(scan{chains=2})` or `netlist(insert_ties)` runs on it. The runner is `tests/passes.rs` of that crate (`sc-synth` today). Every file is one test, named by its path: `cargo nextest run -p sc-synth --test passes` lists them, and `-E 'test(narrow/)'` runs one folder.

`sc-cmd-synth` has its own runner (`tests/passes.rs`, cases under `tests/passes/uniquify/` and `tests/passes/datapath/`) for the passes that live in the command crates (a `.sw` case of `datapath` runs `word(lower),bit(datapath)` with an `SDC:` file, because the text of the Bit IR holds no arithmetic roles; its function check proves the Bit IR after the pass equal to the lowered one): the case format, the checker and the blessing are the `sc-lit` ones, only the host differs (`sc_cmd_synth::host`), and the function checks are one file, `sc-synth` `tests/case_checks.rs`, which both binaries include. The runner of another crate is the same few lines: a `harness = false` test target with a comment that says why, the `datatest-stable` macro, and the functions that read the case, run the pipeline and check the function. The text side (`sc-lit`) is shared.

## The file

```text
# RUN: word(canonicalize{decoders=true})
# MUTATE: fold.decoder_off_by_one
sc.word 1
module "top" {
  %0 = input "a" : i3
  ...
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NOT: shl
# CHECK-DAG: icmp eq
```

A line that starts with `# ` and an upper-case keyword and a colon is a directive. Every other line is the input text, in order. The input is the canonical text of the IR (`formats/word-text`, or the Bit IR text of `design/frontend-and-synthesis/bit-ir`), so a case written by hand uses the canonical spacing and numbering; the blessing below prints the result in that form.

| Directive | Meaning |
|---|---|
| `RUN: <pipeline>` | The pipeline, written as in the `pipeline` key of a flow step. Exactly one. The options of a pass are its knobs: `clock_gating{min_width=3, implication=true}` (also `implication_conflicts` and `max_candidates`), `lower{controls=true}` (every register control stays on its flop, whatever the library). |
| `SDC: <file>` | A constraint file, relative to the case, for a pass that reads the design's constraints (`datapath`). At most one. |
| `EXPECT-DIAG: <code>` | The run must fail with this code. A case with it has no `CHECK` line. |
| `MUTATE: <name>` | A test-only fault of the pass. The case must fail under it (see below). Any number. |
| `CHECK: <text>` | The text occurs in a line at or after the end of the last match. |
| `CHECK-NEXT: <text>` | The text occurs in the line after the line of the last match. |
| `CHECK-NOT: <text>` | The text does not occur between the last match and the next one (or the end of the output). |
| `CHECK-DAG: <text>` | Lines of this kind in a row match in any order after the last match. |

The text of a check is a literal substring of a line. There are no variables and no patterns: a rule that needs one is a rule for a property test. A case has at least one `CHECK` line unless it has `EXPECT-DIAG:`.

## The function check

Every case is checked twice. The `CHECK` lines say what the pass printed. The function check says the result still does what the input did, so a wrong rewrite fails even when the `CHECK` lines match.

- Word IR: the reference evaluator (`sc_word::Evaluator` with `refines`), with every `dontcare`, division by zero and non one-hot `onehot_mux` a free input. Up to 20 free bits it is exhaustive; above that the two sides are lowered and proved equal by SAT. Keep a case at three or four bits unless the width is the point: a wide case builds the sky130 library once for the process.
- Bit IR: `sc-check` on the combinational cut of each module, paired by name. A register that the pass removed is left out of the pairing; every output port bit must be in both.
- Bit IR after `clock_gating`: the same, without the clock, enable and gate pins of the elements, which the pass changes by design (the enable of a register moves to a gate and its clock to the gate output). The ports and the data and reset pins of the registers are compared, and no output may depend on the output of a gate that the pass added. That a gate has the right enable is the self-check of the pass (it proves each enable again), which runs in every case, and the `CHECK` lines.
- Word IR to Bit IR (`lower`): the Bit IR is simulated on every input pattern and each care bit of each output of the evaluator must equal the output port bit of the same name. A free value (a `dontcare`, a division by zero, a `onehot_mux` that is not one-hot) is no care bit. Keep a case at 20 input bits or fewer: it is exhaustive. A module with a `reg`, `latch`, `clock_gate`, `inst` or `tristate` is not compared, because the evaluator needs the values of its state; the self-check of the pass compares those on random patterns, and the `CHECK` lines say what the case is about.

A case has exactly one module (Word IR), except a `lower` case, which may have several (a hierarchy is not compared).

## The mutation rule

A test must be able to fail. `MUTATE:` names a fault that the pass carries for its tests (the same hooks as the unit tests use). The runner runs the pipeline with the fault and requires that the case fails, by an error of the pass or its self-check, by a `CHECK` line or by the function check. A fault that no one detects is a failure of the case: it says that the case cannot tell the rule from a broken rule.

| Name | Fault |
|---|---|
| `fold.<fault>` | A compare rule of `canonicalise` (`decoder_off_by_one`, `decoder_any_base`, `min_max_arms`, `borrow_low`, `add_eq_plain_k`, `add_ult_no_one`, `shift_off`, `arm_complement`). |
| `width_reduce.<rule>` | A rule of `narrow` (`NarrowRule::name`: `known_const`, `add_narrow`, ...). |
| `facts.<rule>` | A rule of the analysis that `narrow` reads (`FactRule::name`). |
| `dce.read_register` | `remove_unread` also removes a register that something reads. |

`lower` and `clock_gating` have no fault hook: their cases have no `MUTATE:` line, and the `CHECK` lines are the guard (a `CHECK-NEXT` run of lines fails when a gate appears or goes away, `CHECK-NOT` for what must not be made).

A positive case names the fault of its rule. A negative case has none: its failure is the rule firing where it must not, which the `CHECK` lines see. A new fault hook goes into `Mutation` in `sc_synth::host`, with the case that detects it.

## Blessing

`SC_BLESS=1 cargo nextest run -p sc-synth --test passes` writes the `CHECK` lines of a case from the current output: one `CHECK:` for the first line and one `CHECK-NEXT:` for each next line, replacing the old ones. Start a case with the input and the `RUN:` line only, bless it, then read the lines and cut them down to what the case is about. A blessed line is never accepted unseen: the diff of the commit shows it, and the review reads it. The function check still runs when blessing, so a blessed wrong result fails.

Trim a blessed case with `CHECK-NOT` for what must be gone (`CHECK-NOT: shl`) and keep the lines that show the rule.

## Logic passes on AIGER

`sc-logic` has its own runner (`tests/passes.rs`) on the same grammar. A case is `tests/data/<pass>/<name>.aag`: the input is ASCII AIGER (read through `sc-aiger`; there is no other text form), and `RUN:` names the pass with its options (`balance`, `rewrite -z`, `resub -K 6 -N 2`). The printed text is the statistics of the result (`inputs`, `outputs`, `ands`, `xors`, `depth`), so a hand-written case checks them with `CHECK:` lines. A case that ports a published tool has an `EXPECT-REF:` line instead of, or besides, them:

```text
# RUN: balance
# EXPECT-REF: abc "read_aiger {in}; strash; balance; write_aiger {out}" <commit> adder4.ref.aig isomorphic 2026-11-28
```

The fields are the tool, the command that made the recorded file (`{in}` and `{out}` stand for its files), its commit, the file next to the case, `isomorphic` (node for node) or `equivalent` (by function) and the day. The result must meet the comparison. Every case also gets the function check: the result against the input by the simulation of `sc-sim` and a proof of `sc-sat` on the miter. `sc-logic` has no fault hooks, so a case has no `MUTATE:` line. `sc_logic::parity::regenerate_cases` records the references again by running the tool (the ignored tests, `nix develop .#ref`), and `convert_to_cases` moves a pass that still has an `index.tsv` to case files.

## Running a pipeline by hand

`pass run` takes the IR from the header of the file (`sc.word` or `sc.bit`), runs the pipeline and prints the canonical text:

```sh
sc pass run --path case.sw --pipeline 'word(canonicalize{decoders=false}, width_reduce)'
```

They use the same code as the runner (`sc_synth::host`).
