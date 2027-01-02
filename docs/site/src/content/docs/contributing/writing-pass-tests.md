---
title: Writing pass tests
description: How to test a pass on IR text with a case file, CHECK lines, a function check and a mutation.
---

A pass is tested on IR text: one small file holds the input, the pipeline to run and the lines the printed result must hold. The test builds the crate of the pass and the text tools only, never `sc-app` or a whole flow. The design page [Pass tests](/design/platform/pass-tests/) gives the reasons and the measured times.

## When to write one

A new or changed pass adds cases. Each rule of a pass has a positive case (the rule fires and the text shows it) and a negative case (the rule must not fire). A test that runs a whole flow is kept only as a smoke test of an area: one or a few per area, to show that the commands still run together.

## Where cases live

A case is a file under `tests/passes/` of the crate that owns the pass, in a folder named after the pass. `.sw` holds Word IR text, `.sb` Bit IR text and `.sn` a netlist. A `.sw` case whose `RUN:` line has `lower` runs across IRs and prints the Bit IR (`word(lower)`, or `word(lower),bit(dce)`); a `.sb` case with `clock_gating` runs with the library set. Both read the sky130 library set, which the runner builds only for a case that needs it, so the other cases stay fast. A `.sb` case with `logic_opt{recipes=1}` runs the native engine; one with `techmap` maps the Bit IR to the cells of that library set and prints the netlist (`sc.netlist 1`, the Verilog of the writer) followed by the notes of the mapping as `// SYN0421: ...` lines, so a `CHECK` line can name a note (the function check of a map is the read-back proof of the pass, which runs in every case; its options are `scan`, `exclude`, `dont_use`, `multi_output`). A `.sn` case is a netlist: with library lines (`liberty`, `tech_lef`, `cell_lef`, paths relative to the case) it reads its own files; without them it reads the sky130 library set, and `netlist(scan{chains=2})` or `netlist(insert_ties)` runs on it. The runner is `tests/passes.rs` of that crate (`sc-synth` today). Every file is one test, named by its path: `cargo nextest run -p sc-synth --test passes` lists them, and `-E 'test(narrow/)'` runs one folder.

`sc-cmd-synth` has its own runner (`tests/passes.rs`, cases under `tests/passes/uniquify/` and `tests/passes/datapath/`) for the passes that live in the command crates (a `.sw` case of `datapath` runs `word(lower),bit(datapath)` with an `SDC:` file, because the text of the Bit IR holds no arithmetic roles; its function check proves the Bit IR after the pass equal to the lowered one): the case format, the checker and the blessing are the `craft-lit` ones, only the host differs (`sc_cmd_synth::host`), and the function checks are one file, `sc-synth` `tests/case_checks.rs`, which both binaries include. The runner of another crate is the same few lines: a `harness = false` test target with a comment that says why, the `datatest-stable` macro, and the functions that read the case, run the pipeline and check the function. The text side (`craft-lit`) is shared.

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
| `SDC: <file>` | A constraint file, relative to the case, for a pass that reads the design's constraints (`datapath`, `late_cofactor`, `clock_gating` with `constraint_roots`). At most one. A line `#@mode <name>` in it starts another file of the mode `name` (the text before the first such line is the mode `default`, a later file is stored as `<file>@<name>`), so a case can state several modes. A `clock_gating` case with `constraint_roots` prints the lines `// roots <n>` (the clock roots of the constraints), `// note ...` (the notes `SYN1232` to `SYN1238` of the sources it cannot resolve) and the notes `SYN1208` with the kind of the first stop, after the Bit IR. |
| `EXPECT-DIAG: <code>` | The run must fail with this code. A case with it has no `CHECK` line. |
| `MUTATE: <name>` | A test-only fault of the pass. The case must fail under it (see below). Any number. |
| `CHECK: <text>` | The text occurs in a line at or after the end of the last match. |
| `CHECK-NEXT: <text>` | The text occurs in the line after the line of the last match. |
| `CHECK-NOT: <text>` | The text does not occur between the last match and the next one (or the end of the output). |
| `CHECK-DAG: <text>` | Lines of this kind in a row match in any order after the last match. |

The text of a check is a literal substring of a line. There are no variables and no patterns: a rule that needs one is a rule for a property test. A case has at least one `CHECK` line unless it has `EXPECT-DIAG:`.

## The function check

Every case is checked twice. The `CHECK` lines say what the pass printed. The function check says the result still does what the input did, so a wrong rewrite fails even when the `CHECK` lines match.

- Word IR: the reference evaluator (`craft_word::Evaluator` with `refines`), with every `undef`, division by zero and non one-hot `onehot_mux` a free input. Up to 20 free bits it is exhaustive; above that the two sides are lowered and proved equal by SAT. Keep a case at three or four bits unless the width is the point: a wide case builds the sky130 library once for the process.
- Bit IR: `sc-check` on the combinational cut of each module, paired by name. A register that the pass removed is left out of the pairing; every output port bit must be in both.
- Bit IR after `clock_gating`: the same, without the clock, enable and gate pins of the elements, which the pass changes by design (the enable of a register moves to a gate and its clock to the gate output). The ports and the reset pins of the registers are compared, and the data pin too (a flop whose data the pass rewrote under its gate enable `ge` is compared as `ge ? d2 : q` against the old `d`, outside an active synchronous control), and no output may depend on the output of a gate that the pass added. That a gate has the right enable is the self-check of the pass (it proves each enable again), which runs in every case, and the `CHECK` lines.
- Word IR to Bit IR (`lower`): the Bit IR is simulated on every input pattern and each care bit of each output of the evaluator must equal the output port bit of the same name. A free value (an `undef`, a division by zero, a `onehot_mux` that is not one-hot) is no care bit. Keep a case at 20 input bits or fewer: it is exhaustive. A module with a `reg`, `latch`, `clock_gate`, `inst` or `tristate` is not compared, because the evaluator needs the values of its state; the self-check of the pass compares those on random patterns, and the `CHECK` lines say what the case is about.

A case has exactly one module (Word IR), except a `lower` case and a `datapath` case, which may have several (a hierarchy is not compared). A `datapath` case may put `block=<module>` on its `RUN:` line, once for each block (`design.block`), and `knob=<name>:<value>` for a knob of the run, read as the type of its default.

## The mutation rule

A test must be able to fail. `MUTATE:` names a fault that the pass carries for its tests (the same hooks as the unit tests use). The runner runs the pipeline with the fault and requires that the case fails, by an error of the pass or its self-check, by a `CHECK` line or by the function check. A fault that no one detects is a failure of the case: it says that the case cannot tell the rule from a broken rule.

| Name | Fault |
|---|---|
| `fold.<fault>` | A compare rule of `canonicalise` (`decoder_off_by_one`, `decoder_any_base`, `min_max_arms`, `borrow_low`, `add_eq_plain_k`, `add_eq_no_carry_in`, `add_eq_window_no_carry`, `add_eq_sub_plain`, `add_eq_own_bit`, `sub_eq_any_k`, `add_ult_no_one`, `shift_off`, `arm_complement`, `onehot_same_first`, `onehot_same_unproved`, `onehot_pair_swap`). |
| `fold.array_get_<fault>` | A fault of the fold of `array_get` through `array_create` and `array_inject` (`create_off_by_one`, `inject_always_hit`, `wraps_index`, `keeps_undef`, `inject_keeps_undef`). |
| `ff_extract.<fault>` | A fault of `ff_extract`: the hold entries of a `onehot_mux` (`onehot_unproved`, `onehot_no_assumptions`, `onehot_total`, `onehot_flip_hold`, `onehot_flip_reset`, `onehot_in_place`, `onehot_drop_hold_bit`, `onehot_no_cond_entry`, `onehot_cond_flip`, `onehot_no_window`, `onehot_rest_held`, `onehot_join_cond`), the controls it takes (`enable_polarity`, `reset_polarity`, `reset_over_enable`, `hold_below_enable_reset`, `lost_enable_term`) and the holds it removes (`hold_unproved`, `enable_unproved`, `enable_under_reset_dropped`). |
| `width_reduce.<rule>` | A rule of `narrow` (`NarrowRule::name`: `known_const`, `add_narrow`, ...). |
| `facts.<rule>` | A rule of the analysis that `narrow` reads (`FactRule::name`). |
| `gvn.<fault>` | A fault of the numbering of `gvn` (`merge_write_ports`, `read_port_any_address`, `drop_elem_width`, `merge_freeze`, `merge_undef`, `drop_region`, `unsorted_operands`, `no_mirror`, `drop_attr`, `drop_width`, `highest_wins`). |
| `strash.<fault>` | A fault of the structural hashing of `strash` (`max_id_wins`, `wrong_constant`, `two_level_off`, `fold_across_tags`, `merge_across_tags`, `drop_xor_complement`, `drop_self_flip`, `recover_shared`, `price_ignores_sharing`, `no_rehash`, `single_recovery_round`, `keep_dangling`, `skip_array_regions`, `substitute_shape_inners`, `held_not_decided_again`, `readers_of_substituted_not_decided`). |
| `resource_share.<fault>` | A fault of the sharing of `resource_share` (`overlap_shares`, `no_loop_check`, `no_taint_check`, `no_gain_check`, `key_ignores_tag`, `key_ignores_width`, `splits_addend_tree`, `output_not_observed`, `write_port_not_observed`, `latch_not_observed`, `clock_gate_not_observed`, `tristate_not_observed`, `select_not_observed`, `onehot_arm_bit_zero`, `open_shares`, `undef_arm_conditional`, `swapped_arm`, `swapped_operands`, `signed_drops_sign`, `signed_no_negate`, `signed_ignores_tag`; the option `conflicts` of the pass sets the budget of one proof). |
| `memory_share.<fault>` | A fault of the merge of write ports in `memory_share`: `any_address` (ports of other addresses merge), `across_port` (a merge reaches over a port of another address), `overlap` (enables are not checked for exclusion), `open_proof` (a pair the prover refutes counts as exclusive), `swap_arms` and `swap_masks` (the data or the mask `mux` takes its arms the wrong way round), `lane_overlap` (lanes with overlapping masks and other enables merge), `lane_data` (an overlapping bit takes the first port, not the last), `lane_mask` (the lane mask has no enable), `merge_undef` (a port with an `undef` merges), `no_gain` (a merge that does not pay is made) and `first_priority` (the merged port has the first priority of its group). |
| `memory_map.<fault>` | A fault of the mapping of memories to registers of array type in `memory_map` (`drop_keep`, `drop_tag`, `drop_anchor` (a read does not carry the anchor of its read port), `swap_priority` (the write ports act from the highest priority to the lowest), `swap_rows` (a write goes to row `N - 1 - a`), `mask_invert` (a write takes the bits that its mask does not select), `merge_other_row` (the read that merges a write with its row reads the next row), `misroute_read` (the values that replace two reads are swapped, caught by structure as `SYN1705`); the row check catches `swap_rows`, `swap_priority`, `mask_invert` and `merge_other_row` as `SYN1701`). The function check pairs a memory with the array register that replaces it by row: the contents of a memory are one input for each row, named as `memory_map` and `sroa` name the register of that row. |
| `sroa.<fault>` | A fault of the split of registers of array type in `sroa` (`drop_keep`, `drop_tag`, `drop_anchor`, `swap_rows` (a row takes the data of the row opposite it, caught by the row check as `SYN1701`), `skip_subst` (a read inside a masked write is not the element of its row), `subst_any_array` (a read of another array is taken for the element of the array that is written)). The function check pairs an array register with its element registers by the name that `sroa` gives them. |
| `mark_array_reads.<fault>` | A fault of the array-read mark of `mark_array_reads` (`mark_constant_rows`: a table of constants is marked; `mark_shared_rows`: rows that are one signal, or parts of one value, count as distinct; `skip_index_check`: hits on two indices are one decode; `drop_mark`: the mark is not set). The mark is not a function, so a case reads it in the printed text: `CHECK: = onehot_mux array` or `CHECK-NOT: onehot_mux array`. |
| `clock_gating.<fault>` | A fault of a rule of `clock_gating`: `width_exclusive` (a group is gated only above `min_width` bits, not at it), `implied_drops_enable` (a group that joins an implied gate drops its own enable). The hold search has `take_unproved` (a candidate the filter lets through is taken without a proof), `allow_constant` (constants are candidates), `skip_q_read` (the data need not read the flop), `skip_keyable_filter` (flops with an enable are searched), `drop_reset_term` (a found enable loses the reset that wins over it), `ignore_width` (a found group is gated at any width), `skip_cap_check` (a window over the candidate cap is searched), `skip_gate_guard` (an enable that a gate on the clock has already is found again), `gate_equal_only` (the guard compares the enable as a literal only, not by implication), `no_model` (the count run finds no sequential model for any module, so the search is skipped), `cross_region` (the window goes through nodes with a region tag), `starve_conflicts` (a query has no conflicts) `count_unmasked` (the choice counts the cycles of a condition without the reset that opens the gate), `keep_data` (the data of the gated bits is not rewritten), `skip_complete_check` (the node of a condition is replaced although a reader lies outside the gated bits) and `take_unproved_rewrite` (a rewrite that was not proved is applied). `allow_constant` and `skip_q_read` also let a condition with no one in the run be chosen, because that rule would hide them. |
| `dce.read_register` | `remove_unread` also removes a register that something reads. |
| `lower.<fault>` | A fault of the cast lowering of `lower`: `bitcast_swaps_low_bits`, `bitcast_closes_open_bits` (a `bitcast` loses the open bits of its operand), `freeze_keeps_open_bits` (a `freeze` keeps them). |

`lower` has only the cast faults above, and `clock_gating` only the faults of its width test, its implied join and its hold search: the cases of the other rules have no `MUTATE:` line, and the `CHECK` lines are the guard (a `CHECK-NEXT` run of lines fails when a gate appears or goes away, `CHECK-NOT` for what must not be made).

A positive case names the fault of its rule. A negative case has none: its failure is the rule firing where it must not, which the `CHECK` lines see. A new fault hook goes into `Mutation` in `sc_synth::host`, with the case that detects it.

## The check of the cases

`pass_cases` (`sc-cmd-synth` `tests/it/pass_cases.rs`) reads the workspace and fails when a registered pass (the passes of the default pipelines and of the host lists) has no case that runs (a file of a type that the harness of its crate runs, whose `RUN:` line names the pass), when a pass has no fault hook, when a fault hook (a variant of a fault enum of a pass, `<group>.<variant>`) is named by no `MUTATE:` line of a case that runs, or when `Mutation::all()` has no mutation of its name. A fault enum that the check does not know is an error too. The known failures are one list in the file (`GAPS`); an entry whose failure is gone fails the check, so the list only shrinks.

## Blessing

`SC_BLESS=1 cargo nextest run -p sc-synth --test passes` writes the `CHECK` lines of a case from the current output: one `CHECK:` for the first line and one `CHECK-NEXT:` for each next line, replacing the old ones. Start a case with the input and the `RUN:` line only, bless it, then read the lines and cut them down to what the case is about. A blessed line is never accepted unseen: the diff of the commit shows it, and the review reads it. The function check still runs when blessing, so a blessed wrong result fails.

Trim a blessed case with `CHECK-NOT` for what must be gone (`CHECK-NOT: shl`) and keep the lines that show the rule.

## Logic passes on AIGER

`craft-logic` has its own runner (`tests/passes.rs`) on the same grammar. A case is `tests/data/<pass>/<name>.aag`: the input is ASCII AIGER (read through `craft-aiger`; there is no other text form), and `RUN:` names the pass with its options (`balance`, `sop_balance`, `rewrite -z`, `resub -K 6 -N 2`). The printed text is the statistics of the result (`inputs`, `outputs`, `ands`, `xors`, `depth`), so a hand-written case checks them with `CHECK:` lines. A case that ports a published tool has an `EXPECT-REF:` line instead of, or besides, them:

```text
# RUN: balance
# EXPECT-REF: abc "read_aiger {in}; strash; balance; write_aiger {out}" <commit> adder4.ref.aig isomorphic 2026-11-28
```

The fields are the tool, the command that made the recorded file (`{in}` and `{out}` stand for its files), its commit, the file next to the case, `isomorphic` (node for node) or `equivalent` (by function) and the day. The result must meet the comparison. Every case also gets the function check: the result against the input by the simulation of `craft-sim` and a proof of `craft-sat` on the miter. `craft-logic` has no fault hooks, so a case has no `MUTATE:` line. `craft_logic::parity::regenerate_cases` records the references again by running the tool (the ignored tests, `nix develop .#ref`), and `convert_to_cases` moves a pass that still has an `index.tsv` to case files.

## Timing commands on netlist text

The netlist text (`.sn`) is the line `sc.netlist 1`, the library lines and structural Verilog. For the timing commands of `sc-cmd-timing` it takes more header lines, in any order before the Verilog. Each one is classified: read, or an error with a code.

| Line | Meaning |
|---|---|
| `liberty`, `tech_lef`, `cell_lef` | The library, as for every netlist case. |
| `sdc <command>` | One SDC command, read by the SDC reader (`sc-io`) into the constraints of the mode `default`. Only `create_clock`, `set_clock_transition`, `set_input_delay`, `set_output_delay`, `set_input_transition`, `set_load`, `set_dont_touch`, `set_max_fanout` and `set_multicycle_path` are read; any other command is `LB0151`. Errors in the command itself keep the codes of the SDC reader. |
| `wire_rc <kOhm per um> <fF per um>` | The wire resistance and capacitance per unit length. The runner sets `wire.signal_r_kohm_per_um` and `wire.signal_c_ff_per_um` from it. Without the line the timer takes the values of the layers of the technology file, and a text with `sdc`, `die`, `place` or `pin` lines gets the note `LB0154`. |
| `die <x0> <y0> <x1> <y1>` | The die area, integers in database units. One line. |
| `row <name> <site> <x> <y> <orientation> <count> <step x> <step y>` | A row of sites, the fields of a DEF `ROW` statement (origin and step in database units), for a pass that places its cells (`legalize`). |
| `pin <port> <x> <y> [<orientation>] [fixed]` | A placed I/O pin of a port of the top module (`a[3]` for a bit). |
| `place <instance> <x> <y> [<orientation>] [fixed]` | The lower left corner of an instance, placed (or fixed): its name in the top module, or its path from the top (`u0/g1`) in a module with one instance. The orientation is N, S, E, W, FN, FS, FE or FW; the default is N. |

A malformed `wire_rc`, `die`, `place` or `pin` line (a count, a number, a repeat) is `LB0152`, a malformed `row` line `LB0164`; a name that is no instance (by path) or no port of the top module is `LB0153`. The printed text has the same lines, taken from the database after the command, so a buffer that a command placed shows as a `place` line, and the diagnostics the command emitted follow the Verilog as comment lines `// diag <code>: <message>`, for `CHECK` lines. Printing a placed instance that has no path from the top (a module on the way has more than one instance, or the top does not reach it) is `LB0155`; two instances with one path (an escaped name with a `/`) are `LB0160` in a `place` line and in the printed placement.

The runner is `tests/passes.rs` of `sc-cmd-timing` (the commands are layer 4); it moves to `sc-opt` when the engines do. The `RUN:` line is `<command> [<knob>=<value> ...] [<json parameters>]`, for example `optimize {"phases": ["design_rules"]}`. It runs the command with every knob at its default, `run.self_check` on and one thread. The function check simulates the Liberty truth tables of both netlists (input ports and the outputs of sequential cells are free, output ports and the inputs of sequential cells are observed), so a buffer or a remap that changes a value fails the case. The faults of `MUTATE:` are `repair_design.skip_last_move` (the edit leaves out the last pin move of each plan; the self-check of the edit must fail) and `remap.corrupt_splices` (the region check of the remap must fail). The test libraries are in `crates/sc-cmd-timing/tests/libs/`: cells cut from the sky130 high-density Liberty and LEF files, with a small `max_capacitance` on `buf_1`.

## Running a pipeline by hand

`pass run` takes the IR from the header of the file (`sc.word` or `sc.bit`), runs the pipeline and prints the canonical text:

```sh
siliconcraft pass run --path case.sw --pipeline 'word(canonicalize{decoders=false}, width_reduce)'
```

They use the same code as the runner (`sc_synth::host`).
