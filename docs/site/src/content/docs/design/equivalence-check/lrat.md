---
title: LRAT checker
description: The formally proved checker of the proofs of the SAT solver, its theorems, what stays trusted and what it costs.
---

[craft-lrat](/crates/craft-lrat/) checks the proof that a SAT solver gives for the answer `unsatisfiable`, in the format LRAT [@lrat17]. **Its module `proved` is formally proved.** Lean checks this theorem about the Rust code that we compile:

```lean
theorem refuted_sound {F A c} (h : Run F A c) (r : proved.Checker.is_refuted c = ok true) :
    Unsatisfiable F
```

In words: when the checker says that the problem is refuted, the clauses that it was given as the problem have no satisfying assignment. The theorem is in `crates/craft-lrat/lean/ScLrat/Theorems.lean`, `Spec.lean` beside it defines each word in it, and `./dev .#proof cargo xtask proof prove craft-lrat` checks both. The proved part ends at the functions of `crates/craft-lrat/src/proved.rs`. The reader of the format (`reader.rs`) is not proved.

```mermaid
flowchart LR
  solver["SAT solver"] -->|"binary LRAT"| reader["reader, not proved"]
  reader -->|"steps"| proved["proved, the checker"]
  caller["caller"] -->|"clauses of the problem"| proved
  proved -->|"refuted"| caller
  proved -.->|"Charon, Aeneas"| lean["Proved.lean"]
  lean --> thm["Theorems.lean"]
```

The [certificate checker](/design/equivalence-check/certificates/#which-checker-decides) gives it the clauses of each question and the proof of CaDiCaL.

## What is proved

| Theorem | Says |
|---|---|
| `refuted_sound` | When `is_refuted` is true, the clauses that `add_problem` took have no satisfying assignment. |
| `derived_sound` | Each clause that `add_derived` took follows from the problem, also after it was deleted or the problem got more clauses. |
| `follows_sound` | A clause for which `follows` answers `Ok` follows from the problem. |
| `calls_return`, `new_returns` | Each call returns, whatever its arguments are: no panic, no overflow, no endless loop. |

`Run F A c` holds for each checker that comes from `Checker::new` by any sequence of calls, in any order, the refused ones included. `F` is the list of the clauses that `add_problem` took and nothing else, so a clause of the proof never counts as one of the problem.

`follows(clause, hints)` is the question "does this clause follow", without an effect on the clauses. With one hint it asks whether the clause with that identifier is contained in the given one. A caller certifies a set of failed assumptions with it: the clause of their negations follows.

The axioms of each theorem are the three of Lean: `propext`, `Classical.choice` and `Quot.sound`. The end of `Theorems.lean` prints them with `#print axioms`, and the build fails when the list changes.

Not proved: that a right proof is accepted, and that memory suffices.

## What is trusted

- Lean with its kernel.
- Charon and Aeneas [@aeneas22], which translate the Rust source to Lean.
- The models of the Rust library that come with Aeneas. The checker uses those of `Vec`, slices, `Result` and the integers.
- `rustc`, which compiles the same source.
- The caller, who gives the clauses of the problem.

The reader is not trusted. It can only call `add_derived` and `delete`, and the checker checks each step. In the worst case a reader with an error refuses a right proof.

## How it works

A step adds a clause and names the clauses it follows from, the hints, in order. The checker assumes that each literal of the new clause is false. A hint with one literal that is not false yet makes that literal true, so its negation is false. A hint with none contradicts the assumption, and the clause follows. This is reverse unit propagation (RUP).

- **Clauses** are in one array of 32-bit words, the length first. A table has the position for each identifier. Identifiers are consecutive, as CaDiCaL writes them, so no number of the proof sizes an allocation.
- **Assumptions** are marks with the number of the step, so nothing is cleared after it.
- **Deleted clauses** leave a gap. When the gaps take more than half of the array, and more than the table, the clauses that are left are copied to a new array. The copy costs no more than what was deleted since the last one. Peak memory is the array, its copy and the table: linear in the clauses that are there and in the number of steps (4 bytes each).

The invariant of the proof is short because of this layout: each position in the table names words that are a clause which follows from the problem. An array that only grows, or is copied, keeps it without an argument about who owns which words. A free list would reuse the gaps in place and need that argument.

## Decisions

**RUP steps only.** LRAT also has RAT steps, which keep the problem satisfiable or not but add clauses that do not follow from it. CaDiCaL 3.0.1, called with `--quiet --unsat --lrat`, writes none: on 52 questions of the equivalence of a processor core, with 3.4 million added clauses, no step has a negative hint, no identifier is skipped and no variable is new. With `--factor=1` (bounded variable addition) 21 of 45126 and 168 of 95159 steps of two of these files are RAT steps; `block`, `cover` and `condition` gave none there. `factor` is off by default, so the restriction costs no time. It gives the theorem for each clause, which RAT steps would break. The reader refuses a RAT step by name.

**Forward checking.** Each clause is checked when it comes, while lrat-trim [@lrat-trim23] reads the whole proof first and checks the clauses that the empty clause needs: 56 to 66 % of them on three of the files. Forward checking needs no proof in memory and can run inside the solver, clause by clause.

Time and peak memory from a pipe to the verdict, the best of 7 runs on an Intel Core i7-14700 with other load:

| Proof | Size | lrat-trim | lrat-trim, forward | craft-lrat |
|---|---|---|---|---|
| `div170` | 52.1 MB | 0.48 s, 107 MB | 0.73 s, 18 MB | 0.39 s, 21 MB |
| `div60` | 20.4 MB | 0.18 s, 52 MB | 0.27 s, 12 MB | 0.14 s, 13 MB |
| `div20` | 17.2 MB | 0.18 s, 46 MB | 0.21 s, 12 MB | 0.13 s, 12 MB |
| `div0` | 8.6 MB | 0.11 s, 27 MB | 0.08 s, 9 MB | 0.05 s, 8 MB |
| `goal0` | 2.9 MB | 0.03 s, 16 MB | 0.02 s, 8 MB | 0.01 s, 6 MB |

**An own checker.** These were looked at first:

| Checker | Why not |
|---|---|
| [ordeal-lrat](https://crates.io/crates/ordeal-lrat) 0.39.3 (Apache-2.0) | The closest one: RUP only, translated by Aeneas, with a soundness theorem in Lean. It takes the whole proof as a list in memory, allocates for each clause and each hint, and refuses a hint that is satisfied already, which CaDiCaL writes: `goal0` is refused, and `div0` takes 1.7 s where craft-lrat takes 0.07 s. The crate has the lowering of an SMT solver in the same file. |
| [varisat-checker](https://crates.io/crates/varisat-checker) 0.2.2 (MIT or Apache-2.0) | Its own proof format, no proof of soundness, last release in 2020. `varisat-lrat` only writes LRAT. |
| [arborstone-check](https://crates.io/crates/arborstone-check) 0.0.1 (MIT or Apache-2.0) | An empty crate that holds the name. |
| cake_lpr [@cake-lpr21] | Verified down to the machine code, which is more than we have. It is CakeML, a separate process that reads the problem from a file, so the solver cannot call it clause by clause. |
| The LRAT checker in Lean (`Std.Tactic.BVDecide.LRAT`) | Proved, and made to run inside Lean. |

The statement of the theorem follows the last one: a checker that answers `true` implies that the formula has no model.

**Aeneas at a fixed commit.** `nix/aeneas.nix` pins it with the Charon commit and the Rust nightly of its lock file, `lakefile.toml` and `lake-manifest.json` pin its Lean library and Mathlib, and `nix/lean-aeneas.nix` has the Lean release that they need. They are in the shell `.#proof` only.

What would change these decisions: a solver setting that needs RAT steps and saves more time than it costs in the theorem, or a proved checker that takes clauses one by one at this speed.

## Keeping the proof true

`lean/ScLrat/Proved.lean` is the translation of the source. Two checks tie them together:

- `cargo xtask ci`, also with `--light` and `--quick`, compares the blake3 digests in `lean/proved.b3` with the source, the translation, each file of the proof and the pins. It needs no tool. A change of one of them without a new proof fails.
- The nightly run translates the source again and compares (`cargo xtask proof extract craft-lrat`), and lets Lean check the theorems (`cargo xtask proof prove craft-lrat`).

`./dev .#proof cargo xtask proof prove --write craft-lrat` translates, proves, and writes the digests only when the proof holds. The first run builds Aeneas and Charon from source and fetches Mathlib as built by its project; later ones take about a minute.

## Tests

The suite in `tests/it/suite.rs` runs on the checker and on changed copies of it, each of which it has to refuse (`mutants.rs`). It compares random steps and random refutations of problems with up to five variables with all assignments. `reader.rs` has each kind of broken proof: a hint left out, a wrong literal, a wrong identifier, a clause used after its deletion, a proof that is cut at each byte, and a proof for another problem.
