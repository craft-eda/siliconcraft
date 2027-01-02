# craft-lrat

## Purpose

Layer 0, see `xtask/layers.toml`. An LRAT proof checker, formally proved: for `src/proved.rs`, Lean checks `theorem refuted_sound {F A c} (h : Run F A c) (r : proved.Checker.is_refuted c = ok true) : Unsatisfiable F`, which says that when the checker says that the problem is refuted, the clauses that it was given as the problem have no satisfying assignment. The theorems are in `lean/ScLrat/Theorems.lean`, `./dev .#proof cargo xtask proof prove craft-lrat` checks them, and the proved part ends at the functions of `src/proved.rs`. It has no dependency, so it can be published as it is.

## Parts

- `src/proved.rs`: the checker. Proved, and the only part that is.
- `src/reader.rs`: reads binary LRAT and calls the checker. Not proved, not trusted.
- `src/error.rs`: the texts of `Error`. Not proved.
- `lean/`: the Lake package `ScLrat`. `ScLrat/Proved.lean` is the translation of `src/proved.rs`; never edit it. `Spec.lean` has the definitions that the theorems use and `Theorems.lean` the theorems: a reader has to check these two only. `Arena.lean`, `Literals.lean`, `Invariant.lean` and `Calls.lean` are the proof. `Invariant.lean`, `Inv`, is the invariant; start there.
- `lean/proved.b3`: the digests of the source, of the translation, of the proof and of the pins of the tools, written by `cargo xtask proof prove --write craft-lrat` after the proof held. `cargo xtask ci --light` compares them.

## Rules

- The mark "formally proved" stands for `src/proved.rs` and the theorems as written. Claim no more, and keep code without a proof out of that file.
- A change of `src/proved.rs`, `lean/` or the pins: run `./dev .#proof cargo xtask proof prove --write craft-lrat` and commit what it writes. Never write a digest by hand. The proof of `craft-blast` uses this Lean package: run the command without a crate to write its digests too.
- `src/proved.rs` stays in the subset that Aeneas reads (its README at the commit in `nix/aeneas.nix`): no `return` in a nested loop, no iterators, no formatting, no generic over a mutable reference. A new library function needs a model in Aeneas. A function without one becomes an axiom in `Proved.lean`, and `cargo xtask proof extract craft-lrat` refuses that.
- No `sorry` and no axiom but `propext`, `Classical.choice` and `Quot.sound`: the end of `Theorems.lean` checks this for each theorem. A new theorem goes there too.
- RUP steps only. With RAT steps a derived clause need not follow from the problem, and `derived_sound` and `follows_sound` would be false.
- No allocation by a number of the proof. Errors are values.
- No workspace crate and no external crate, dev-dependencies included.
- Do not run `lake` by hand in `lean/`: it runs git in the folder of each package, and in one that is no repository of its own it changes ours (the address of `origin`). `cargo xtask proof prove craft-lrat` keeps git below `lean/`.
- The commit of Aeneas is in `nix/aeneas.nix` and `lean/lakefile.toml`, the Lean version in `nix/lean-aeneas.nix` and `lean/lean-toolchain`. They change together.

## Tests

- `./dev cargo nextest run -p craft-lrat`. `tests/it/suite.rs` tests the checker, with random problems against all assignments. `tests/it/mutants.rs` builds changed copies of `src/proved.rs` with `rustc` and expects the suite to fail for each. `tests/it/reader.rs` has each kind of broken proof.
- `./dev .#proof cargo xtask proof extract craft-lrat` and `./dev .#proof cargo xtask proof prove craft-lrat`, in the nightly run. The first use builds Aeneas (about half an hour) and fetches Mathlib (about 8 GB in `target/lean-packages`, one folder for all proved crates).
- Design page: `design/equivalence-check/lrat.md`.
