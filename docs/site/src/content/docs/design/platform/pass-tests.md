---
title: Pass tests
description: A pass is tested on IR text, in the style of lit and FileCheck, with a function check and a mutation for each case.
---

A pass is tested by one small text file: the input IR, the pipeline to run and the lines the printed result must hold. The test builds the crate of the pass and the text tools only. The contributing page "Writing pass tests" gives the file grammar and examples; this page gives the decisions and the evidence.

## Decision

- **Case files.** A case is a file `tests/passes/<pass>/<name>.sw` (Word IR) or `.sb` (Bit IR) in the crate of the pass. A line `# RUN: <pipeline>` holds the pipeline, written as in the `pipeline` key of a flow step; the options of its passes are the knobs. The input text is the other lines. The `CHECK:`, `CHECK-NEXT:`, `CHECK-NOT:` and `CHECK-DAG:` lines read the printed text, as in LLVM `lit` and `FileCheck` [@llvm-lit] and [@llvm-filecheck].
- **The commands.** `pass.run` reads an IR text, takes the IR from its header (`sc.word` or `sc.bit`), runs a pipeline and prints the canonical text. It is thin: the body is `sc_synth::host`, which the test runner calls too, so the command and the test run one code path. Each pass runs through the one runner of `craft-pass`, with its input and result checks and its self-check. The passes that run are the Word passes `canonicalize`, `width_reduce`, `gvn` and `lower`, the Bit passes `dce`, `clock_gating`, `logic_opt`, `port_constants` and `inline`, and the netlist passes `insert_ties` and `scan` (the header `sc.netlist 1` of a netlist text, its library lines and structural Verilog). The passes of the command crates run in the tests of their crate (`uniquify`, `datapath`). A placed IR text has no host. The command is `pass.run` in `sc-cmd-pass`.
- **The checker** is `craft-lit`, about 200 lines: literal substring matching on lines, no variables and no patterns. `CHECK-NOT` and `CHECK-DAG` follow the rules of FileCheck; the module doc of `check.rs` says where the crate is stricter.
- **The runner** is `datatest-stable`: a `harness = false` test target that makes one test of each file, named by its path, so nextest lists, filters and times each case.
- **Every case is checked twice.** The `CHECK` lines say what the pass printed. The function check says the result still does what the input did: `craft_word::Evaluator` with `refines` (every free value an input; exhaustive up to 20 free bits, a SAT proof on the lowered circuits above) for the Word IR, `sc-check` on the cut of each module for the Bit IR. A wrong rewrite then fails even when the `CHECK` lines match. No new evaluator was written: the oracle of the unit tests (`tests/it/common/word_oracle.rs`) is included by path.
- **Logic passes.** `craft-logic` uses the same driver on `.aag` files: ASCII AIGER through `craft-aiger`, no new text form. A case names the pass in `RUN:` and either checks the printed statistics (AND count, depth) with `CHECK:` lines or points to the recorded output of a published tool with `EXPECT-REF:` (tool, command, commit, file, comparison, day). The recorded parity data of `balance` is converted: the same inputs and outputs, one case file each, in the place of `index.tsv`; `parity::regenerate_cases` records it again. The function check is the simulation of `craft-sim` and a proof of `craft-sat` on the miter of input and output. The other passes of `tests/data` keep their `index.tsv` until they are converted (`parity::convert_to_cases` does it).
- **Mutation rule.** `MUTATE: <name>` names a test-only fault hook of the pass (`FoldMutation`, `NarrowRule`, `FactRule` and `DceFault`). The runner runs the case with the fault and requires that it fails: an error of the pass or of its self-check, a `CHECK` line, or the function check. A fault that nobody detects fails the case, so each positive case proves that it can fail. A negative case has no fault of its own: its failure is the rule firing where it must not.
- **Blessing.** `SC_BLESS=1` writes the `CHECK` lines of a case from the current output: one `CHECK:` and then `CHECK-NEXT:` lines, replacing the old ones. The function check still runs, so a wrong result is not blessed. The diff shows the lines and the review reads them. The switch is an environment variable and not a flag because nextest passes no flags to a test of this harness.

## Evidence

### `filecheck` is not used

The `filecheck` crate (Bytecode Alliance, used by Cranelift) was checked first [@filecheck-crate]. It was left out for three reasons.

- Its last release is from March 2020, and the crate has no `CHECK-NEXT`, `CHECK-NOT` or `CHECK-DAG` by those names: its directives are `check:`, `sameln:`, `nextln:`, `unordered:` and `not:` with another syntax (regular expressions and variables) and its own rule for `not:`. The case files would need a translation layer that is as large as the checker.
- Its licence expression, `Apache-2.0 WITH LLVM-exception`, is not on the allow list of `deny.toml`, so it would add an exception for a checker of 200 lines.
- Literal text is enough for the printed IR text. A rule that needs a pattern is a rule for a property test.

### `datatest-stable` is used

`datatest-stable` 0.3.3 (released 2025-09-29, `nextest-rs` organisation, `MIT OR Apache-2.0`) passes `cargo deny`, works with nextest and makes each file one test [@datatest-stable-crate]. Its dependencies are `camino`, `fancy-regex`, `libtest-mimic` and `walkdir`, all under the allowed licences. A `harness = false` target is the one place where the repository rule "one test binary per crate" gives way; `AGENTS.md` says so.

### What the converted cases cover

The canonicalisation tests of the compare rules (rules 6, 10, 11 and 12: decoders, shifts by a constant, minimum and maximum, a compare and a subtract of one pair, the equality and the compare of a sum, the arms of a select) and the rules of the canonical form (constants, identities, slices, extensions, concatenations, selects, `undef` arms, predicates, tagged ops) are text cases under `tests/passes/canonicalize/`. The narrowing rules (`known_const`, `add_narrow`, `sub_narrow`, `mul_narrow`, `neg_narrow`, `shl_narrow`, `icmp_prefix`, `shift_amount`, `div_dividend`, `guarded_dividend`), the analysis rules that decide a result (`add_known`, `or_known`), the tagged mark and the facts switch are cases under `tests/passes/width_reduce/`. A positive case names the fault of its rule, and the runner shows that the fault is found.

What stays in `tests/it`, because text cannot say it: the sweeps over widths with a SAT proof at 8 and 16 bits, the second run that changes nothing, the result at 1 and many threads, the counts of the rules, the checks of each analysis rule against the evaluator and by the demanded-mask probe, the marks through the runner (an array read is a flag that the text form does not carry), and the lowering of decoder groups, which is no pass.

### Build and run time

Measured on 2026-11-29 on the shared 16-core host at a load average of 50 to 60 (the load of the other lanes, not of these runs), one run each, back to back in one worktree with the dependencies built. Times in seconds. The one-line edit appends a comment to `canonicalize.rs` and rebuilds the test binary. Only the ratios mean something.

| Step | Before | After |
|---|---|---|
| Run of the tests that were converted | 42 tests of `canon_compare`, `narrow_rules` in `tests/it`: 26 s of test time (190 tests of the five files took 70.7 s, the 148 that stay take 44.2 s) | 63 case files in `tests/passes`: 0.9 s of test time (3 s with the start of nextest) |
| Build of the test binary of the crate (incremental, after the tests changed) | `it`: 286 s (first build of the binary) | `it` and `passes` together: 33 s (`it` is smaller by the converted files) |
| Rebuild after a one-line edit in `canonicalize.rs` | `it`: 76 s | `it`: 54 s; `passes` alone: 13 s |
| Rebuild of the binary that tests the pass, after the same edit | `it`: 76 s | `passes`: 13 s (32 s before the conversion, with the same load) |

A test of the pass that only needs `passes` builds and links 13 s after an edit of the pass, against 54 to 76 s for `it`, and runs in about a second. The converted tests were never the slow ones of `sc-synth`, so the saving in the run time of the crate is small; the gain is the rebuild loop of a pass author and the cases that no longer need a builder in Rust. The slow tests that the issue names (the repair and buffer tests of `sc-app`, 60 to 250 s each) are not converted here; each area moves its tests when it is next touched.

## What would change it

- A pass whose input is not a Word or Bit IR text (the netlist, the placed design) needs its own text form first; then `pass.netlist` and `pass.placed` and their case files follow the same grammar.
- A rule that needs variables or patterns in the check lines moves to a property test, or the checker grows a pattern language if several rules need one.
- The environment variable of the blessing is replaced by a flag if nextest passes flags to a `harness = false` target.
- A second crate with pass tests (`sc-opt`, `sc-place`) adds its own runner of a few lines on `craft-lit`; if the runners grow alike, the shared part moves into `craft-lit` behind a feature.
