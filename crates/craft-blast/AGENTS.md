# craft-blast

## Purpose

Layer 0, see `xtask/layers.toml`. A bit-blaster, formally proved: operators on words of literals become gates, and gates become clauses. For `src/proved.rs`, Lean checks `theorem blast_sound {I W P g} (h : Run I W P g) (value : I32 → Bool) : ∃ a, (∀ l ∈ I, bit a l = value l) ∧ (∀ k ∈ W, Satisfies a k) ∧ ∀ f ∈ P, f a`: for each value of the inputs there is an assignment that satisfies every clause written, and in which the result of each operator has the value of the operator. The theorems are in `lean/ScBlast/Theorems.lean`, `./dev .#proof cargo xtask proof prove craft-blast` checks them, and the proved part ends at the functions of `src/proved.rs`. It has no dependency.

## Parts

- `src/proved.rs`: the gates, the operators on words, the clauses and `write`, which gives them to a `Sink`. Proved, and the only part that is.
- `src/error.rs`: the texts of `BlastError`. Not proved.
- `lean/`: the Lake package `ScBlast`, which uses the package `ScLrat` of `craft-lrat` for the meaning of assignments, literals and clauses. `ScBlast/Proved.lean` is the translation of `src/proved.rs`; never edit it. `Spec.lean` has the definitions that the theorems use and `Theorems.lean` the theorems: a reader has to check these two and `ScLrat/Spec.lean` only. `Gates.lean` is the proof of the gates (`Inv` is the invariant, `Gives` what a gate function does; start there), `Words.lean` of `ite_word`, the sum and the product, `Bits.lean` of the operators that work bit by bit, the comparisons and the words without gates, `Shifts.lean` of the shifts, `Division.lean` of `udivrem`, `Clauses.lean` of the clauses and of `write`.
- `lean/proved.b3`: the digests of the source, of the translation, of the proof, of the files of `craft-lrat` and of the pins of the tools, written by `cargo xtask proof prove --write` after the proof held. `cargo xtask ci --light` compares them.

## Rules

- The mark "formally proved" stands for `src/proved.rs` and the theorems as written. Claim no more, and keep code without a proof out of that file. Not proved: that the clauses refute what is false, and that a call with good operands is not refused. The tests cover both.
- A change of `src/proved.rs`, `lean/`, the pins or the proof of `craft-lrat`: run `./dev .#proof cargo xtask proof prove --write` and commit what it writes. Never write a digest by hand.
- `src/proved.rs` stays in the subset that Aeneas reads, see the AGENTS.md of `craft-lrat`. An `enum` must not have the name of one in `craft-lrat` (`Error`): both translations then define the same instance, and no file can import both.
- A new operator: the function in `src/proved.rs`, its theorem in one of these files, a constructor of `Op` in `Spec.lean`, its case in `Op.sound` and `calls_return`, a row of `OPERATORS` in the tests and a mutant.
- No `sorry` and no axiom but `propext`, `Classical.choice` and `Quot.sound`: the end of `Theorems.lean` checks this for each theorem. A new theorem goes there too.
- No workspace crate and no external crate, dev-dependencies included.
- Do not run `lake` by hand in `lean/`, see the AGENTS.md of `craft-lrat`.

## Tests

- `./dev cargo nextest run -p craft-blast`. `tests/it/suite.rs` compares each operator with its value, by the clauses of the gates: all operands at widths 0 to 4, random ones at 63, 64, 65 and 128 bits. `solver.rs` is a small solver for the gate functions and for laws. `mutants.rs` builds changed copies of `src/proved.rs` and expects the suite to fail for each; its harness is the one of `craft-lrat`.
- `./dev .#proof cargo xtask proof extract craft-blast` and `./dev .#proof cargo xtask proof prove craft-blast`, in the nightly run.
- Design page: `design/equivalence-check/blast.md`.
