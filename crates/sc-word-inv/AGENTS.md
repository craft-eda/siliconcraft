# sc-word-inv

## Purpose

Layer 3, see `xtask/layers.toml`. Inductive invariants of the control state of a Word IR module: a model checker (rIC3, untrusted) finds them, Lean checks them. Codes `WIV0001` to `WIV0099` (`src/codes.rs`). The command is `cargo xtask word-inv` (`xtask-stack/src/word_inv.rs`).

## Chain

1. `model::build(ir, spec)`: `sc_equiv_word::to_model`, the one-clock encoding of `sc-equiv-model` (`Encoding::Two`, free values are AIG inputs) and an extra latch `first` (1 in step 0 only). The property is a 1-bit-or-wider output port `p`; each bit gives a bad `!first & !p`. The reset port, if any, is held active in step 0 (`first | rst`). Every register starts free in step 0.
2. `ric3::run`: `$SC_RIC3/bin/ric3 check model.aig --cert cert.aig --ui false ic3`. The answer is the last line of standard output (`UNSAT`, `SAT`, `UNKNOWN`). `SAT` leaves a witness in `cert.aig`.
3. `invariant::from_certificate`: the certificate is a certifaiger witness (latches mapped to model latches by `MAPPING` comment, else `=n` symbols, else by position; the properties are the lemmas, bad literals that must be 0). The invariant is the conjunction of the negated lemmas over the mapped latches, with `first` read as 0. A lemma that reads an input or a latch that is no state bit is refused (`WIV0004`).
4. `lean::theorems`: a Lean predicate `ScInv.inv` over the bits of the state (`s.<path>.getLsbD k`) and the theorems `inv_base`, `inv_ind`, `inv_safe` (each `simp only [sc_ops, <module>.next, <module>.outputs ...]` then `bv_decide`), the inductive `Reach` (first step with the reset held) and `reach_safe`. Lean accepting the file is the proof; nothing else is trusted. `#print axioms` shows `Lean.ofReduceBool` from `bv_decide`.
5. `lake::Package`: copies `crates/sc-word-lean/lean` to a build folder and runs `lake build` and `lake env lean`.

## Start convention (same on the Lean side)

- The AIG: all registers free in step 0, reset held active in step 0, properties checked from step 1. The Lean side: `Reach` has `init`: `Reach (next i s f)` for every `s`, `f` and every `i` that holds the reset active, and `step`. A state of the AIG in step `t >= 1` is a `Reach` state.
- The map from latches to Lean fields: `sc_word_lean::layout` lists the registers of the flattened design in the order of the model (registers of a module in op order, then its instances depth first; a memory is one entry for each row) with their Lean path and bit offset; `model::build` pairs them with `Encoded::regs` and refuses a count or width that differs (`WIV0002`). A wrong pairing can only make the Lean check fail.

## Rules

- rIC3 and the certificate are untrusted; the code here never decides. The theorems are what Lean checks.
- The reader of the certificate is the one of `sc-equiv-cert` (`aiger::read`).
- One model checker run and one Lean run for each property set; the cone of the lemmas is walked once with an explicit stack.

## Tests

- `nix develop -c cargo nextest run -p sc-word-inv`: the certificate reader on hand-written witnesses, and the Lean side with invariants written by hand (accept, a clause dropped, an invariant the reset does not establish). They need `lake` and `lean`.
- `SC_RIC3=<store path> nix develop -c cargo nextest run -p sc-word-inv --run-ignored all`: the chain with the real rIC3 on a counter, a two-entry FIFO, a chain of registers, a counter in an instance, and a false property (a witness, no theorem).
- `flows/` holds the Ibex trials: `ibex-probes.patch` adds `probe_*` output ports to two Ibex modules (the frontend has no hierarchical references), the wrappers `fifo_inv_top.sv` and `prefetch_inv_top.sv`, and the flows that write the Word IR text (see the header of each flow).
