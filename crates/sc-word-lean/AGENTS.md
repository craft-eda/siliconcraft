# sc-word-lean

## Purpose

Layer 3, see `xtask/layers.toml`. Exports a Word IR to Lean 4 (shallow embedding) so that a proof of an RTL design against a Lean spec can start from the Word IR. The Word IR is read with the text reader of `sc-word`. Codes `WLN0001` to `WLN0099` (`src/codes.rs`).

## Parts

- `src/` is the exporter: `export(ir, top)` and `export_text(text, file, top)` give one Lean file, deterministic. Each module becomes a namespace with the structures `Inputs`, `State`, `Free`, `Outputs` and `def step (i) (s) (f) : Outputs x State`, a chain of `let`s that calls one function of `ScWord` per op. Hierarchy: the callee `step` is called, its `State` and `Free` are fields of the caller.
- `lean/` is the Lake package `ScWord` (`import ScWord`): one definition per op in `ScWord/Ops.lean`, the trusted semantics. A downstream proof depends on it by a Lake path dependency. `lean-toolchain` matches the Lean of the dev shell; nothing is downloaded.
- Free values (`undef`, an index past the end, a `shiftx` bit past the operand, a division by zero, a `onehot_mux` that is not one-hot, a `tristate` that is off) are fields of `Free`. The initial state is the argument `s`. A proof quantifies over all of them.
- One step is one clock period: the clock operands of `reg` and `write_port` are not read, so a module has one clock. `clock_gate`, `inout` ports and library instances are refused (`WLN0002`, `WLN0004`, `WLN0005`).

## Rules

- The non-test code does not use the evaluators of `sc-word` (`Evaluator`, `eval_comb`, `ParallelEvaluator`): the export is an independent reading of the format page. They are used in `tests/it/` only, to hold the Lean semantics equal to the reference evaluator.
- A change to the meaning of an op changes the page, `lean/ScWord/Ops.lean`, the emitter and the differential test together.

## Tests

- `nix develop -c cargo nextest run -p sc-word-lean`. The differential test runs `lean` (from the dev shell) once for all cases; it builds `ScWord` with `lake`. `tests/data/ibex_alu.sw` is Ibex at a896ef22 (Apache-2.0, `data-sources.toml`).
