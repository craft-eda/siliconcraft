# sc-word-lean

## Purpose

Layer 3, see `xtask/layers.toml`. Exports a Word IR to Lean 4 (shallow embedding) so that a proof of an RTL design against a Lean spec can start from the Word IR. The Word IR is read with the text reader of `sc-word`. Codes `WLN0001` to `WLN0099` (`src/codes.rs`).

## Parts

- `src/` is the exporter: `export(ir, top)` and `export_text(text, file, top)` give one Lean file, deterministic. Each module becomes a namespace with the structures `Inputs`, `State`, `Free`, `Outputs` and three functions: `outputs (i) (s) (f) : Outputs` and `next (i) (s) (f) : State`, each a chain of `let`s (only the cone of what it returns) that calls one function of `ScWord` per op, and `step`, their pair (`step_eq` is `rfl`). Hierarchy: an instance calls `Callee.outputs` and `Callee.next` on the same inputs; the callee `State` and `Free` are fields of the caller.
- `outputs` and `next` are `@[irreducible]`. `simp only [M.outputs, M.next]` unfolds one level (through the equation lemmas, which `simp` uses for irreducible defs) and leaves each `Callee.outputs ..` folded, so a lemma about the callee rewrites inside the parent. `rfl`, `decide` and `whnf` at default transparency do not open a module by accident. `step` is not irreducible: `simp only [M.step, M.outputs, M.next]` unfolds everything of a flat module, as `bv_decide` proofs need.
- `lean/` is the Lake package `ScWord` (`import ScWord`): one definition per op in `ScWord/Ops.lean`, the trusted semantics. A downstream proof depends on it by a Lake path dependency. `lean-toolchain` matches the Lean of the dev shell; nothing is downloaded.
- Free values (`undef`, an index past the end, a `shiftx` bit past the operand, a division by zero, a `onehot_mux` that is not one-hot, a `tristate` that is off) are fields of `Free`. The initial state is the argument `s`. A proof quantifies over all of them.
- One step is one clock period: the clock operands of `reg` and `write_port` are not read. The export checks that the registers and write ports of the top and of every instance below it use one clock, followed through `freeze`, `bitcast` and instance ports (`src/clock.rs`, `WLN0006`; only the top is checked, since a callee with two clock ports may be wired to one clock by its parent). Latches have no clock operand and are not checked. `clock_gate`, `inout` ports and library instances are refused (`WLN0002`, `WLN0004`, `WLN0005`).
- A loop through an instance that no bit takes part in (the page allows it: an output of the callee that does not read the input that the loop feeds) has no order as one call. The export finds the instances on cycles of the word graph (`sc-kernel` `cyclic_components`) and splits each into one call of `Callee.outputs` for each class of outputs that read the same input ports (port level, from a summary of the callee), with a zero for the ports the class does not read. A cycle that stays is `WLN0003`. `Callee.next` is always called once, with every operand.
- Each def has `set_option maxRecDepth` sized from its number of `let`s (the elaborator recurses once or twice for each).
- `src/layout.rs`: `layout(ir, top)` gives the Lean names of the top (port fields, and the registers of the flattened design in the order of the equivalence model with their Lean path), from the same functions as the export (`plan`, `state_names`). `sc-word-inv` uses it.
- `lean/ScWord/Attr.lean` registers the simp set `sc_ops`; every `def` of `Ops.lean` carries `@[sc_ops]`, so `simp only [sc_ops]` unfolds all ops to `BitVec` terms for `bv_decide`.
- `flows/ibex_core.tcl` exports the phase-1 configuration of `ibex_core` (see the header of the file for the commands).
- The modules are written in parallel, in hierarchy order in the file; the lets of a module are serial (one module is one unit).

## Rules

- The non-test code does not use the evaluators of `sc-word` (`Evaluator`, `eval_comb`, `ParallelEvaluator`): the export is an independent reading of the format page. They are used in `tests/it/` only, to hold the Lean semantics equal to the reference evaluator.
- A change to the meaning of an op changes the page, `lean/ScWord/Ops.lean`, the emitter and the differential test together.

## Tests

- `nix develop -c cargo nextest run -p sc-word-lean`. The differential test runs `lean` (from the dev shell) once for all cases; it builds `ScWord` with `lake`. The differential test covers hierarchy: the reference evaluator does not cross instances, so the test evaluates each instance on its own and iterates until the results settle (the cases must have no free value read by an output of a callee). `tests/data/ibex_alu.sw` is Ibex at a896ef22 (Apache-2.0, `data-sources.toml`).
