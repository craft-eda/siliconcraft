---
title: Bit lowering
description: How the Word IR becomes the Bit IR, op by op, and what the lowering checks.
---

## Decision

`synth.lower` turns each module of the Word IR into a module of the Bit IR. The rules are local: an op becomes a fixed pattern of bit nodes, and a later pass cleans up. The result is checked against the reference evaluator before it is committed.

- **Modules and ports.** One Bit IR module for each live Word IR module that is not a library module, with the same name and one port per bit (`a[0]`, `a[1]`, ...). A module is lowered after the modules it instantiates, because an instance needs the ports of its callee; otherwise modules go in ID order.
- **Order inside a module.** The input ports first. Then the other ops, each after the ops it reads, the lowest op ID first among those that are ready. Then the data inputs of registers and latches, then the output ports. A register, latch, clock gate or instance can read a value that depends on its own result, for example two instances that read each other's registered outputs. When no op is ready, the lowest of these ops is lowered with a placeholder node for each value it still waits for, and the placeholders are resolved in one pass at the end of the module (`BitIr::resolve_placeholders`), also in the slots of the row that defines the value. So a register whose enable is its own complement, a clock gate whose enable is its own output and an instance whose input is its own output lower like any other. A register and a latch do not wait for their data input at all. Only a loop through logic cannot be ordered (`SYN0107`), and the Word IR verifier refuses it first.
- **Constants and bit moves** make no node. `const` is the constants 0 and 1, `slice`, `concat` (first operand most significant), `replicate`, `zext` and `sext` rearrange literals.
- **`and`, `or`, `xor`** of any number of operands, and the reductions `and_r`, `or_r`, `xor_r`, are balanced trees: the list is cut in the middle, so the depth is the base-2 logarithm of the length, rounded up. `or` is an AND of complements. `not` is a complemented edge and makes no node.
- **Folding at construction.** A gate whose operands are a constant, equal or opposite makes no node (`a & 1`, `a & !a`, `a ^ a`, `a ^ 1`). Nothing else is simplified: the same gate twice is two nodes. Structural hashing and rewriting belong to the logic optimisation.
- **`mux`** is `(s & t) | (!s & f)` per bit: three AND nodes. **`onehot_mux`** is the AND-OR form: bit `k` is the OR over `i` of `sel[i] & d_i[k]`, a balanced tree. A select that is not one-hot is a don't-care in the Word IR, and the AND-OR value is the one the lowering gives it.
- **`dontcare`** takes 0, the value that costs the least; every candidate has the same cost, so the tie goes to 0. The note `SYN0102` is raised once for each module and counts the bits. The self-check compares care bits only, so it never holds the 0 against the evaluator.
- **Registers.** A `reg` is one `dff` per bit, named by the declared name of the bit (`sc_word::bit_names`): bit 1 of a register that holds `q[7:4]` is `q[5]`. The clock and the asynchronous reset are controls of the flop; the enable and the synchronous reset are controls of the flop only where a usable flop of the library can carry them, and go into the data otherwise (see Controls of the flop or of the data below). The flop takes its controls in the priority the Word IR defines (asynchronous reset, synchronous reset, enable). A reset to a constant is a set or reset control, chosen per bit by the bit of the constant. A synchronous reset to a value that is not constant always becomes a multiplexer in front of `d`, and the enable becomes `en | rst`, because the reset wins over the enable. A reset under the enable (`rst sync_en`) to a constant is the synchronous control `rst & en`, which is exact because the flop takes its synchronous control before its enable; to a value that is not constant it is a multiplexer in front of `d`, and the enable stays. The data input is set last. **`latch`** is one `latch` per bit and **`clock_gate`** one `clock_gate` element, named the same way.
- **Instances.** An instance of a module is an `inst` with one literal for each input bit of the callee, port by port, and one output literal for each output bit. An instance of a library module is a fixed cell on the library cell of the same name; each pin is named by its index in the master, and the instance name is the cell name. A library module that the loaded library does not match is `SYN0108` (no such cell), `SYN0111` (no such pin) or `SYN0112` (a port wider than one bit).
- **Tri-state.** A `tristate` keeps the Bit IR value of its data, and its enable is noted on each bit through `concat`. A bit that reaches an output port becomes a tri-state port node bound to the enable, the data and the smallest usable cell with a three-state output; the other bits of that port are ordinary port bits. A module without a usable such cell is `SYN0103`. A `tristate` that feeds logic, a register, an instance or nothing is `SYN0105`: the Bit IR holds a tri-state driver only as a port node. A module with a tri-state port cannot be instantiated (`SYN0106`), because the Bit IR does not instantiate it.
- **Register controls.** The Word IR register carries its enable and its synchronous reset from elaboration on: `synth.elaborate` runs the pass `take_controls` (`controls.rs`) through the pass runner before it freezes the copy, so the saved Word IR, its text form, the frozen copy and the equivalence model all carry them, like the generic register of a synthesis flow [@yosys-dff]. The frontend writes a held value as `mux(s, x, q)` (or `mux(s, q, x)`), with `q` the output of the register itself, and a synchronous reset as a branch to a constant. From the data down, a hold is the enable `s` (or `!s`) and the data `x`; nested holds and an enable the register has already are one AND. A branch `mux(r, c, x)` with a constant `c` is the synchronous reset `r` to `c`: outside the holds it wins over the enable (`rst sync`, as `if (rst) ... else if (en) ...` writes it), inside them it acts only while the enable is 1 (`rst sync_en`, as `if (en) if (rst) ...` writes it), and no hold below it is taken, because the enable would then gate the reset too. A register with an asynchronous reset takes its holds but no second reset. A multiplexer whose arm is part of the register (a slice of `q`) or another value stays data, and the multiplexers that nothing reads any more are removed. The pass takes every control, whatever the library. Its self-check is the one of the runner (`WordRefinement`, on `synth.self_check_patterns` patterns): every register is compared with the Word IR of the frontend by its clock, its next state (`reg_next`) and its asynchronous reset, not by its operands, so a pass may move logic between the data and the controls; a difference is `SYN0002`. The pass also checks every register it changes exactly, right after the change and whatever `synth.self_check` says (`verify_controls` is the same check on two whole Word IRs): the one-bit selects of the multiplexers and of the controls are the variables, the arms (the data, the constants, the register itself) are opaque, and for every value of the selects the register before and after must choose the same arm; a difference is `SYN0114` and the Word IR is left as it was. So a reset that is 1 for one value of a 32-bit counter is checked like any other, where random patterns would almost never see it. With at most 8 selects the check tries all `2^k` values. With more, each side becomes a circuit over the selects that gives the number of the arm it chooses (one multiplexer per bit of the number for each multiplexer of the data, an AND for each AND of a control), written as clauses [@tseitin68], and the in-process solver of `sc-sat` [@minisat03] proves that the two numbers never differ; a model is turned back into select values, walked like an enumerated value and reported the same way (`SYN0116` if the walk finds no difference, a fault of the check). The work of one register is bounded (`ProofBudget`, counted in work, never time): at most 10000 multiplexers on its selects and ops of its controls (each control op visited once per control or select, each encoded once per side), then either at most 256 walks or one clause set in proportion to those, and at most 10000 conflicts. A register whose check does not finish within that gets its operands back, keeps its multiplexers as data and gets the note `SYN0115`; the peeling itself has no cap. The solver is the one the other exact checks use, so no new crate was needed; the bound of 8 for the enumeration keeps a register with a few selects off the solver, and the conflict and multiplexer bounds would change if a corpus design reported `SYN0115` for a register of ordinary size. With these bounds the PULP variants `cheshire.default` (1136 registers changed, among them `clr_id_q` of `axi_riscv_lrsc` with 17 selects) and `pulp_c910.default` (3081, among them `retire_inst2_cur_pc_addend0` of `ct_rtu_rob_rt` with 18) leave no register unproven. The metrics are `synth.elaborate.controls.*`, with `unproven` for the registers left as they were.
- **Controls of the flop or of the data.** The lowering keeps a control of a register as a control of the Bit IR flop where a usable flop of the library can carry it (`Carriers`, from `map::seq::carriers`): the enable of a bit when a flop has an enable pin and the asynchronous control of that bit (a clear for a 0 bit, a preset for a 1 bit), a synchronous reset bit to a constant when a flop has a synchronous control of its kind (a reset for a 0 bit, a set for a 1 bit, so the bits of one register may use different flops). Any other control goes into the data, exactly, before the logic optimisation: an enable is `en ? d : q`, a synchronous reset that wins over the enable is `rst ? rv : d` outside the enable (and `en | rst` opens an enable that stays), a reset under the enable is `rst ? rv : d` inside it. A reset under the enable that stays is the synchronous control `rst & en`, built only when a bit needs it. Measured with every control kept on the flops instead (`sky130_fd_sc_hd` has no flop with an enable and an asynchronous reset, so the 90 enable bits of the registers with a reset of `cdc-fifo-gray` became multiplexers after the optimisation): 530 cells and 5056.10 um2 on `cdc-fifo-gray`, against 403 cells and 4506.82 um2 with those controls in the data, and 133984.75 um2 against 133493.03 um2 on `ibex-small`. `LowerOpts::carriers` sets the controls that stay for a test. The mapping then chooses how to build each control that stays ([Technology mapping](/design/frontend-and-synthesis/technology-mapping/)).
- **Region tags.** Every node an op makes carries the datapath region tag of the op, including the elements and the cells.
- **Adders.** `add` of two operands, `sub` and `neg` are one form: `a - b = a + !b + 1` and `neg a = 0 - a`. The adder is Brent-Kung at every width [@brentkung82]: each bit makes a generate `a & b` and a propagate `a ^ b`, an up-sweep tree and a down-sweep combine them with `(g, p) o (g', p') = (g | p & g', p & p')`, and the sum is `p ^ carry`. A carry-in that is not the constant 0 is one more position below bit 0. Only the gates that a sum bit or a carry reads are made, and constants fold at construction, so `neg` and an add of a constant make fewer nodes. The `datapath.default_adder` knob has one value (`brent_kung`); other adders are not provided.
- **Compare.** `eq` and `ne` are an XOR per bit and a balanced OR. The unsigned orderings read the carry-out of `a + !b + c`: `uge` is the carry with `c = 1`, `ult` its complement, `ugt` the carry with `c = 0` and `ule` its complement. The signed orderings use the sign of the difference with the overflow correction [@parhami]: the sign is `p ^ c` for the propagate `p` of the sign bits and the carry `c` into them, the overflow is `c ^ c_out`, so the difference is negative when `p ^ c_out`. That gives `slt` and `sge` with `c = 1`, `sle` and `sgt` with `c = 0`. A compare makes only the carry tree, with no sum bits.
- **Shifts.** `shl`, `shru` and `shrs` are a logarithmic barrel shifter [@pillmeier02]: stage `j` moves the bits by `2^j` when amount bit `j` is set, for each `2^j` below the width, as one multiplexer per bit. The stages compose, so a total shift of at least the width pushes every bit out. The amount bits above the last stage are ORed in a balanced tree, and when that is set a last multiplexer per bit gives the fill. This fill path is our own, not from the cited design: it implements the out-of-range rule of the Word IR: an amount at or above the width gives 0 for `shl` and `shru`, and the sign bit for `shrs`.
- **Counter tree.** A sum of many rows (`mul`, `add` of three or more operands) keeps its bits by weight, one column for each bit of the result. A bit that is the constant 0 is dropped, and the constant 1 bits are added into one constant that is placed in the columns at the end. A Dadda tree reduces the columns to two rows [@dadda65]: each stage takes every column down to the next height of the series 2, 3, 4, 6, 9, 13, ..., with full adders (3:2 counters: two XOR and three AND nodes) and half adders (2:2 counters: one XOR and one AND), oldest bits first. The two rows go to the Brent-Kung adder. Carries past the top column are dropped.
- **`mul`.** An operand that is a constant: the canonical signed digits of the constant [@reitwiesner60; @avizienis61] give a sum of shifted copies of the other operand with no two adjacent digits. A power of two is a shift and makes no node [@bernstein86]. Two digits are one adder (`x * 7` is `(x << 3) - x`), more go to the counter tree. When both operands are sign extensions (the top bits are one literal that is not 0), the Baugh-Wooley array is used [@baughwooley73]: with `n` and `k` the widths before the extension, the partial product of exactly one sign bit is complemented, and the constant `2^(k-1) + 2^(n-1) + 2^(n+k-1)` modulo `2^(n+k)` makes up for the complements, so no row is subtracted. The product has `n + k` bits; at a wider result the top bit is copied, at a narrower one the columns above the result are not made. Any other operands are extended to the result width and use the unsigned array with only the columns below the result width. Constant 0 bits prune their rows, so a zero extension costs nothing.
- **Divide and remainder.** A divisor that is the constant 0 is a don't-care in the Word IR: the result is 0 and the note `SYN0113` counts the bits. A divisor that is not constant adds no gate for zero. `divu` and `modu` by `2^k` are a slice. `divs` and `mods` by a positive `2^k` add the bias `2^k - 1` when the dividend is negative and shift arithmetically (our own rule, not from a cited source); the remainder is the dividend minus the shifted quotient. Any other divisor uses the restoring array [@parhami, ch. 13 and 15]: for each quotient bit from the top, the partial remainder and the next dividend bit are subtracted by the divisor in one adder two bits wider than the operands, the top sum bit is the sign, the quotient bit is its complement, and a multiplexer chooses the difference or the shifted value. Signed division works on absolute values: the quotient is negated when the signs differ, the remainder takes the sign of the dividend. The most negative value divided by -1 has the absolute value `2^(w-1)`, which is the most negative value again, so the quotient wraps as the Word IR defines.
- **`SYN0101`.** Every op kind and `icmp` predicate that the Word IR verifier accepts has a rule, so the code is a guard for an op kind or predicate that a verified Word IR cannot hold. The Word IR builders refuse such ops, so no test reaches the guard.
- **Not provided.** Arithmetic on full-adder and half-adder cell nodes, the reduction cell-mix experiment (reductions are plain AND, OR and XOR trees), internal tri-state nets, Booth and Wallace multipliers, and non-restoring or radix-4 dividers.

```mermaid
flowchart TD
  w["Word IR module"] --> in["Input ports"]
  in --> body["Ops in dependency order"]
  body --> late["Data of registers and latches"]
  late --> out["Output ports and tri-state ports"]
  out --> v["Bit IR verifier"]
  v --> sc["Self-check against the evaluator"]
  sc --> c["Commit"]
```

## Architectures

Each arithmetic architecture, by kind. `done` means the lowering builds it; `planned` means it is not provided.

<!-- BEGIN architecture table (cargo xtask docs writes it) -->

**Final adders**

| Architecture | Status | Source |
|---|---|---|
| Ripple carry | planned |  |
| Brent-Kung | done | [@brentkung82] |
| Kogge-Stone | planned |  |
| Sklansky | planned | [@sklansky60] |
| Han-Carlson | planned |  |
| Ladner-Fischer | planned |  |
| Carry-select | planned |  |
| Conditional-sum | planned |  |
| Ling | planned |  |
| Hybrid | planned |  |

**Compressor trees**

| Architecture | Status | Source |
|---|---|---|
| Dadda | done | [@dadda65] |
| Wallace | planned |  |
| Carry-save chain of 3:2 counters | planned |  |
| Carry-save chain of 4:2 counters | planned |  |

**Multipliers**

| Architecture | Status | Source |
|---|---|---|
| Unsigned array rows into the tree | done |  |
| Baugh-Wooley signed | done | [@baughwooley73] |
| Booth radix 4 | planned |  |
| Booth radix 8 | planned |  |
| Constant multiplication by canonical signed digits | done | [@reitwiesner60; @avizienis61] |
| Shift for a power of two | done | [@bernstein86] |

**Dividers and remainder**

| Architecture | Status | Source |
|---|---|---|
| Restoring array | done | [@parhami] |
| Non-restoring | planned |  |
| SRT radix 2 | planned |  |
| SRT radix 4 | planned |  |
| Power-of-two slice or shift | done |  |

**Shifters**

| Architecture | Status | Source |
|---|---|---|
| Logarithmic barrel shifter | done | [@pillmeier02] |

**Comparators**

| Architecture | Status | Source |
|---|---|---|
| Equality by XOR and OR tree | done |  |
| Ordering by the carry of a - b | done | [@parhami] |

<!-- END architecture table -->

## The self-check

With `synth.self_check` on (the default), `sc_synth::lower::check::self_check` draws random values for the free values of each Word IR module: its inputs and the results of its registers, latches, clock gates and instances. It gives the same bits to the matching inputs of the cut of the Bit IR module (`sc_check::comb_cut`), evaluates the Word IR with `sc_word::ParallelEvaluator` (64 patterns per word, with the value and care rules of `sc_word::Evaluator`) and the Bit IR with `sc_check::simulate`, and compares on the care bits of the evaluator, one word of 64 patterns at a time:

- every Word IR value with its literals;
- every output of the cut: the driver of each output port bit, the enable and data of each tri-state port, the clock, enable and test enable of each clock gate, each pin of an instance or a fixed cell, the clock of each flop, and the next state of each flop and latch. The next state is read from the pins and the present value with the priority of the Bit IR (asynchronous control, synchronous control, enable) and compared with `sc_word::reg_next_lanes` and `latch_next_lanes`, so a swapped reset polarity, a wrong enable or a folded synchronous reset that is wrong is found.

`check.sim_words` words of 64 patterns are drawn for each module, from a seed that depends on the run seed and the module. A free value that selects a `onehot_mux` (an input or a register output) is drawn one-hot on three patterns of four, because a select that is not one-hot is a don't-care and a random 16-bit select is one-hot once in 4096 patterns. A select computed by logic is not biased. A difference is `CHK0001`, which names `synth.lower`, the module, what differs, the bit and the pattern.

The pairing of a value with its literals is the `ValueMap` that `lower` returns, so no key is needed and the in-place key `id_key` is not used. This is a check of our own work. Sign-off is the external checker.

## Evidence

- **Time.** `crates/sc-synth/tests/lower_measure.rs` (ignored; `SC_LOWER_PAIRS`, release build, shared host) lowers one module of 2 x pairs one-bit registers, where each register is enabled by the complement of the other, so no register can be lowered first and every register needs placeholders. Seconds, one run each, at a load average of 24 to 26:

  | Registers | `lower` (one pass per module) | Alternative: `replace_uses` and `kill_node` per placeholder | Self-check, 16 words |
  |---|---|---|---|
  | 500 | 0.001 | 0.009 | 0.003 |
  | 1000 | 0.002 | 0.044 | 0.006 |
  | 2000 | 0.006 | 0.128 | 0.015 |
  | 4000 | 0.011 | 0.467 | 0.030 |
  | 16000 | 0.069 | 4.323 | 0.240 |

  The alternative column is the cost of the design that was replaced, measured earlier at a different load than the other two columns: resolving each placeholder with `replace_uses` and `kill_node` scans every slot of the Bit IR, so its time grows with the square of the register count (4x per doubling). `resolve_placeholders` makes one pass. The self-check grows in step with the register count and the number of patterns: about 15 µs for each register at the default 16 words (1024 patterns), 2.5 to 3.5 times the time of `lower`. Lower `check.sim_words` to cut it in proportion.

- The rules above are checked against the evaluator. Tests in `crates/sc-synth/tests/lower.rs`: `logic_ops_match_eval` (2 to 5 operands), `reductions_are_balanced` (depth of 2, 5, 8, 9, 16 and 33 bits), `n_ary_trees_are_balanced`, `mux_chain_priority`, `onehot_mux_and_or` (a decoded select, and a select that is not one-hot), `reg_with_async_reset_and_enable`, `sync_reset_to_a_constant_and_to_a_value`, `seq_elements_are_named`, `latch_and_clock_gate_lowered`, `register_feedback_needs_no_placeholder`, `cross_coupled_instances_use_placeholders`, `library_cell_instance_is_fixed_cell` (`dlclkp_1` of `sky130_hd`), `tristate_port_binds_cell`, `internal_tristate_is_syn0105`, `region_tags_carried`, and `lower_is_deterministic` (one thread and eight threads give the same Bit IR, map and notes).
- The arithmetic rules are checked in `crates/sc-synth/tests/lower_arith.rs`:
  - `exhaustive_widths_1_to_6` runs every pair `(a, b)` at widths 1 to 6 through `add`, `sub`, `neg`, the ten `icmp` predicates and the three shifts, and compares each bit with `sc_word::Evaluator` (every bit is a care bit).
  - `wide_arithmetic_matches_ripple_reference` proves `add`, `sub`, `neg` and the ten compares equal to a ripple-carry and ripple-comparator reference with `sc_check::check_comb` at 16, 32 and 64 bits. `wide_shifts_match_decoder_reference` proves the shifts equal to a reference that decodes the amount at 16 and 32 bits (at 64 bits the proof takes about two minutes, too long for the suite), and `wide_shifts_match_native_model` runs every amount from 0 to twice the width, every amount with one bit set, and 64 values of `x` for each, against native integer shifts at 16, 32 and 64 bits.
  - `brent_kung_depth`: the depth of the deepest sum bit, in AND and XOR nodes, is 2, 6, 10, 14, 18 and 22 for `add` at 2, 4, 8, 16, 32 and 64 bits (4 more for each doubling, at most 4 times the base-2 logarithm of the width) and 3, 5, 9, 13, 17 and 21 for `sub`; a ripple adder is 2 times the width. `add_node_count_is_linear`: 220 gates at 32 bits and 470 at 64.
  - `shift_amount_wider_than_width` (width 5, every amount from 5 to 31, which sets the stage bits and the two bits above them) and `shrs_amount_at_width_sign_fills` (widths 1 to 16, amounts at the width, above it, with a high bit set), and `neg_and_constant_operands_fold`, `arithmetic_nodes_carry_the_region_tag`.
  - Mutations that these tests find: a carry-in of 0 in `sub`, a sign fill of 0 in `shrs`, dropping the amount bits above the stages, and a signed compare that reads the carry without the sign bits.
- The multiplier, divider and counter-tree rules are checked in `crates/sc-synth/tests/lower_mul.rs`:
  - `exhaustive_widths_1_to_5` runs every pair at widths 1 to 5 through `mul`, `divu`, `divs`, `modu` and `mods` against `sc_word::Evaluator` (the bits of a zero divisor are don't-care and are counted, not compared). `signed_mul_patterns` runs every shape of the two operands (sign extension, zero extension, plain input; 1 to 4 bits each, at result widths below, at and above the product width) exhaustively. `multi_operand_add` runs 3 to 6 operands exhaustively and 7 to 40 operands on random values. `csd_constant_mul` and `divide_by_every_constant` run every constant at 6 bits. `exhaustive_8_bit_division` runs all 65536 pairs.
  - `random_vectors_8_16_32_and_17x17`: 4096 fixed-seed vectors at 8, 16 and 32 bits (plain, and the widening product of sign-extended halves) and 17 x 17 signed to 34 bits (the shape of the 17-bit multiplier of Ibex `RV32MFast`). `signed_17x17_matches_native_products`: the corner values in every pair and 65536 random pairs against native integers.
  - `eight_bit_products_match_shift_add` and `signed_products_match_ripple_rows` prove the product equal to a shift-and-add reference and to the same Baugh-Wooley rows summed by ripple adders, with `sc_check::check_comb`, up to 8 x 8. The sweep pairs internal nodes of the two circuits, and a Dadda tree shares none with a row-by-row ripple sum beyond the partial products, so the proof is a miter of the whole product: its time grows by about 8 for each added bit (5 s at 8 x 8), and the suite stops at 8 x 8. A 17 x 17 product is covered by simulation instead. `wide_multi_operand_add_matches_ripple_chain` proves five 16-bit operands. `wrong_baugh_wooley_constant_is_found` shows that the sweep reports a reference with a wrong constant.
  - `csd_constant_mul` (`x * 7` has the gates of `(x << 3) - x`, a power of two and 0 have none, `x * -1` the gates of `neg`), `divs_min_by_minus_one`, `signed_division_rounds_toward_zero`, `div_by_zero_is_dontcare` (the constant zero divisor gives zeros and the note `SYN0113` with the bit count) and `pow2_divisor_is_slice` (no gate, the output literals are the input literals).
  - Sizes, `multiplier_sizes` (AND and XOR nodes, depth in AND and XOR levels; an OR is an AND of complements):

    | Product | AND | XOR | Depth |
    |---|---|---|---|
    | 8 x 8, 8-bit result | 109 | 49 | 13 |
    | 16 x 16, 16-bit result | 487 | 225 | 23 |
    | 32 x 32, 32-bit result | 2017 | 961 | 33 |
    | 17 x 17 signed, 34-bit result | 1150 | 527 | 33 |

  - Mutations that these tests find: a Baugh-Wooley constant without its top bit, a Dadda carry that is dropped, a sign bias that is on the wrong bits in the signed division by a power of two.
- Register controls, `crates/sc-synth/tests/controls.rs`: every test takes the controls through the pass runner (the check against the Word IR before the pass), lowers the result and self-checks the lowering. `a_hold_in_either_phase_is_the_enable`, `nested_holds_and_an_enable_of_the_register_are_one_conjunction` (mixed phases too), `an_arm_that_is_part_of_the_register_or_another_value_stays_data`, `a_reset_outside_the_holds_wins_over_the_enable` (active high and low; with a library that has a synchronous reset flop and no set, bit 0 stays on the flop and bit 1 goes into the data), `a_reset_inside_the_holds_acts_under_the_enable` (with the hold below it left as data, and with the enable of the register), `an_asynchronous_register_takes_its_holds_but_no_second_reset`, `a_wrong_rewrite_is_found_by_the_check_against_the_input` (an enable in the wrong phase is `SYN0002` on the next state, and the runner leaves the Word IR as it was), `a_control_stays_on_the_flop_only_where_a_flop_can_carry_it` (sky130 and a library with a synchronous reset flop), `a_reset_under_the_enable_to_a_value_builds_no_and` (from the text form) and `random_chains_of_holds_and_branches_keep_the_next_state` (300 registers with chains of up to four holds, constant branches and other multiplexers in random order and phase, every reset kind, selects of one bit, of a comparison of three bits and of an AND of two inputs), `a_rare_reset_keeps_its_priority` (a reset that is 1 when a 32-bit counter is all ones, in both priorities), `the_exact_check_finds_a_swapped_priority` (the two priorities swapped and an enable in the wrong phase are `SYN0114`), `twenty_nested_holds_are_taken_and_proved` (twenty holds become one enable, proved by SAT), `the_proof_finds_a_wrong_enable_over_twenty_selects` (the enable with its last term negated, which differs for one value of nineteen selects, and the enable without its last term are `SYN0114`), `a_register_whose_check_does_not_finish_keeps_its_multiplexers` (a budget of 0 conflicts and one of 5 multiplexers leave the register and its ops as they were, with `SYN0115`) and `an_asynchronous_register_keeps_its_enable_bit_by_bit` (an enable flop with a clear and another with a preset keep the enable of a register reset to `0b10` on the flop). Every exact check in these tests runs twice, by enumeration and by SAT for every register, and the two must give the same verdict; the random chains also check that both find each taken enable put in the wrong phase. Swapping the two priorities in the pass, letting the exact check accept everything, letting the proof accept a counterexample, counting a proof that ran out of conflicts or multiplexers as done, never finishing a proof, not giving an unproven register its operands back, capping the peeling at 16 and deciding the enable of an asynchronous register for the whole register each make them fail. The mutations listed under the technology mapping evidence make them fail. `crates/sc-app/tests/frontend_commands.rs` checks that `synth.elaborate` saves the Word IR with the controls taken.
- State that reads its own output: `register_enabled_by_its_own_complement`, `clock_gate_enabled_by_its_own_output` and `instance_that_reads_its_own_output` lower and pass the self-check. The self-check finds a wrong port bit order, a swapped reset polarity, a wrong enable and a data bit read in place of another under a 16-bit one-hot select (`self_check_finds_a_wrong_port_bit_order`, `self_check_finds_a_swapped_reset_polarity`, `self_check_finds_a_wrong_enable`, `wide_one_hot_select_is_exercised`); without the one-hot bias the last one finds nothing. Each kind of cut output has a corrupting test: `self_check_finds_a_wrong_latch_next_state`, `self_check_finds_wrong_clock_gate_pins`, `self_check_finds_a_wrong_flop_clock`, `self_check_finds_a_wrong_instance_input`, `self_check_finds_a_wrong_fixed_cell_input` and `self_check_finds_wrong_tristate_pins`. `SYN0108`, `SYN0111` and `SYN0112` each have a test.
- The self-check can fail: `self_check_finds_a_wrong_lowering` breaks one AND node after lowering and expects `CHK0001` with the module, the op and the bit. Reversing the operand order of `concat`, using XOR in place of OR in `onehot_mux`, cutting the trees at the first element and swapping set and reset in the asynchronous controls each make tests fail.
- `crates/sc-app/tests/synth_lower.rs` runs the command: the contract row, the registered knobs, the Bit IR it commits and its counts, the errors that leave the epoch as it was, `SYN0005` when the self-check is off, and the work of the self-check set by `check.sim_words`.

## Revisit when

Per-instance selection of the multiplier recoding or the adder lands. Booth recoding, and non-restoring or radix-4 dividers, are measured against the Dadda tree and the restoring array on area and depth. A check can pair the internal nodes of a Dadda tree with a ripple-rows reference, which would bring the 17 x 17 proof back. A design needs tri-state nets inside a module. A measurement shows that the three AND nodes of a `mux` or the structure of the trees cost more after optimisation than another lowering of the same op. The self-check becomes the bottleneck of a large design again.
