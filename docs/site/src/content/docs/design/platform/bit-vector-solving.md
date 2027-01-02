---
title: Bit-vector solving
description: The solver for quantifier-free bit-vector formulas, the steps before the SAT solver, what its proofs cover and the measurements behind each choice.
---

## Decision

`sc-bv` (layer 3) decides quantifier-free bit-vector formulas (`QF_BV` of SMT-LIB 2). It reads a script, rewrites the formula with rules that only decide or simplify, bit-blasts what is left to an and-inverter graph, and gives the clauses to an external SAT solver that writes an LRAT proof. A model is checked on the formula as it was read. No command calls the crate yet; `sc-app` uses it for the table of its diagnostic codes.

```mermaid
flowchart TD
  read["Read the SMT-LIB script"] --> rw["Rewrite: rules, equality substitution, polynomials"]
  rw --> dec{"Decided by rewriting?"}
  dec -- "yes" --> ans["Answer"]
  dec -- "no" --> ls["Local search, fixed limit"]
  ls --> found{"Model found?"}
  found -- "yes" --> chk
  found -- "no" --> blast["Bit-blast to an and-inverter graph, make clauses"]
  blast --> sat["SAT solver with an LRAT proof"]
  sat --> pf{"Answer"}
  pf -- "unsat" --> lrat["Proof checker"]
  pf -- "sat" --> chk["Check the model on the formula as read"]
  lrat --> ans
  chk --> ans
```

- **Two traits, one solver process.** The clauses go through `sc_sat::SatSolver` (see [SAT solving](/design/platform/sat-solving/)), so the circuits do not know the engine. `cadical.rs` is the only place that knows the external programs: one call writes the clauses and the assumptions as a DIMACS file in a new folder, runs CaDiCaL [@cadical-cav24] with `--shrink=0` and, when a conflict limit is set, `-c`, and reads the model from a file. The proof goes to a pipe, and a thread of the same process (`sc-lrat-check`) reads it while the solver runs and gives each step to `sc-lrat`. The problem of the checker is the clauses of the file in their order, the assumptions last. The CPU time of the thread is counted apart (`checker_cpu`), and the benchmark leaves it out of the scored time by the name of the thread. An engine that writes proofs also implements `Certified`, a trait with one method, `proof_checked`, which is true when the last answer was unsatisfiable and the checker refuted the clauses with its proof; any other outcome of the check is the error `SBV0002` with the reason. There is no second solver trait: the proof is a fact about the last answer, and a caller that needs it asks for `Certified` where it asks for `SatSolver`. The process starts from nothing at each call, and the assumptions are unit clauses of that call, so the core is all of them.
- **What an LRAT proof covers.** The checker `sc-lrat` [@lrat17] accepts the proof that the clauses it was given are unsatisfiable, and the checker itself is proved: Lean checks that when it says refuted, the clauses have no satisfying assignment (see [LRAT checking](/design/equivalence-check/lrat/)). It takes RUP steps only, as CaDiCaL writes them by default, and refuses any other step. It does not cover what made the clauses: the reader, the rewriter, the circuits and their encoding. A wrong rewrite rule or a wrong circuit gives clauses that are unsatisfiable for the wrong formula, and the proof is then still accepted. A lemma of the abstraction is a clause that the proof takes as given, so its soundness rests on the tests as well. Every rewrite rule has a Lean theorem for all widths (`crates/sc-bv/lean`, checked by `tests/it/lean.rs`; `Table.lean` refuses a rule without a theorem and any axiom but `propext`, `Classical.choice` and `Quot.sound`). The theorems are about the rules as written in Lean; that the Rust code does the same is read and tested, not proved. The rest is carried by tests: every operator on all operands of small widths against plain integer arithmetic, with the rewriter and the circuits against the values (`tests/it/ops.rs`); every rule of `build.rs` over all values at the widths 1 to 4, with the form of its result (`tests/it/rules.rs`); random small formulas against all assignments (`fuzz.rs`); random formulas that hold for a known assignment, up to 193 bits, where no answer may be unsatisfiable and no term may change its value (`planted.rs`); the rules that only decide (`wide.rs`, `normalize.rs`); each lemma for all operands of the widths 1 to 6 and for structured wider operands (`lemmas.rs`); and the fuzzer of the benchmark tool against two reference solvers. A satisfiable answer is checked by evaluation on the formula as read (`eval.rs` and `value.rs` use neither the rewriter nor the circuits), and a model that fails is the error `SBV0003`.
- **The rewriter is a port.** Each rule of `build.rs` is a rule of the rewriter of Bitwuzla 0.9.1 at its default level [@bitwuzla-cav23; @bitwuzla-repo], carries its name and applies under the conditions of its source: no rule is more eager. The one other rule, the swap of the branches of an `ite` with a complemented condition, is from Lean 4 [@lean4-cade21]. The preprocessing passes (`variable_substitution`, `embedded_constraints`, `flatten_and`) and the circuits (ripple-carry adders, a shift-add multiplier, a restoring divider, barrel shifters, the two-level rules of the graph [@brummayer06]) are ports too. The licence text is `crates/sc-bv/LICENSE-BITWUZLA`. Each rule has a test that builds the shape with `intern`, so nothing has rewritten it, and checks the value and the form of the result.
- **Polynomial normal form.** Sums, products, complements and shifts by a constant are written as polynomials over atoms with coefficients modulo $2^w$ (`normalize.rs`, after the `normalize` pass of Bitwuzla). An equality becomes the polynomial of the difference: true when it is 0, false when it is a non-zero constant, otherwise written again with shared summands cancelled. The form is kept only when its estimated adder and multiplier cost does not grow. Every limit counts work (terms of a polynomial, products, work of the formula: `MAX_TERMS` 256, `MAX_WORK` 50 million, no polynomial above 4096 bits), and a term past a limit is an atom.
- **Rules that only decide.** An equality that the polynomial leaves open goes to a second normaliser that never writes a term, so its forms may be larger than the terms and hide their structure. It has three rules, each holding for all values and a divisor of 0 included. *Remainder by quotient:* $\mathrm{urem}(a,b) = a - b\cdot\mathrm{udiv}(a,b)$ with the quotient as an atom, the rule `BV_ADD_UREM` of Bitwuzla read from right to left. *Bitwise operators:* a tree of `and`, `xor` and `not` over at most 8 variables is a linear combination of their conjunctions, with the Möbius transform of the truth table as coefficients, the basis of SiMBA [@simba22], so that `x * y = (x | y) * (x & y) + (x & ~y) * (~x & y)` is an identity of polynomials. *Slices over a constant:* `concat(h, c)` with a constant of $k$ bits is $2^k l + c$, with `l` built by the `setWidth` lemmas of Lean 4. Then `cases.rs` splits the conditions of the `ite` terms under both sides into at most 3 leaves, rebuilds both sides for each value and compares the polynomials: true when every case is, false when every case differs by a constant (`apply_ite` of the `bv_decide` normalisation of Lean 4 [@lean4-tactics] and `EQUAL_ITE` of Bitwuzla, carried to the end; for the signed division the case split on the signs). Each rule names its source in its module docs; the identities that they decide are in the evidence below.
- **Local search before the circuits.** The propagation-based local search [@pbls17; @pbls-ternary20] runs on the rewritten formula with a fixed limit of 10 000 propagation steps and 2 000 000 value updates, and seed 1 (`PREPROP` in `solve.rs`). It is the engine of Bitwuzla 0.9.1 (`ls.cpp`, `bitvector_node.cpp`) without constant bits and bounds. It can only answer satisfiable, and its values are checked on the formula as read. It is serial: one walk over values, and one propagation step is small. When it finds nothing, the circuits run.
- **Abstraction of wide operators, off.** `abstraction.rs` is a port of the abstraction module and its lemmas [@bitwuzla-abstraction24]: a product, quotient or remainder of 33 bits or more gets fresh bits, the solver runs, and a model that is wrong for an operator gets a lemma (general ones first, then an instance for the values, then the operator itself). An unsatisfiable answer under the abstraction is unsatisfiable, and a model where every abstracted operator has its value is a model. It is off in `Options::default()` because each round is one call of a process engine that starts from nothing.
- **`shrink = 0`.** CaDiCaL runs without the shrinking of learnt clauses, the setting of Bitwuzla 0.9.1 (`src/sat/cadical.cpp`).
- **Limits count, never time.** The refinement has `max_rounds` (after which every operator is bit-blasted) and instances for values (`value_divisor`); the rewriter has 64 rounds; every polynomial and rule limit counts terms, products or limbs; a solver call has a conflict budget from `Budget` and the job. Only the benchmark tool has time limits. The same formula and options give the same result at any load of the host.
- **Too large formulas.** The rows of the term store, the limbs of constants, the nodes of the graph and the bits of all terms are 32-bit numbers. A count over its limit is the error `SBV0004`, with no panic on the content of a file. The stores keep the first count over its limit in a flag, the loops over terms read it once for each term, and the circuits of a product and a quotient read it once for each row, so no and-gate returns a `Result`. The limits are in `Options::caps`; the defaults are what the 32-bit number allows, and half of that for terms and limbs so that the work between two reads has room.

## Evidence

All numbers below are from the messages of the commits that made the change. The harness is `bench run`: CPU seconds of the whole process tree of the solver (the box is shared, so never wall time), a limit of 5 s per file, PAR-2 (a file that is not solved counts twice the limit). The limit is 5 s where a message says so (`shrink = 0` and the rewriter); the others give none. Each row is one run of each side, the two run at the same time. The host has 28 threads and was shared: the load average was about 70 to 120 in all measurements, so only differences well above the noise count. "SMT-LIB tuning sample" is 250 files drawn by `bench sample`, a seeded stratified selection of an SMT-LIB release with equal shares by family and no look at any solver; "generated tuning set" is the suite of `bench gen`; "Bitwuzla test files" are the files of the tests of Bitwuzla that the parser reads (`bench import`). These sets are used for tuning, so they are not a held-out comparison.

| Change | Set | PAR-2 before | PAR-2 after | Files |
|---|---|---|---|---|
| `shrink = 0` | SMT-LIB tuning sample | 4.305 | 4.250 | two more solved |
| `shrink = 0` | generated tuning set | 0.605 | 0.597 | none lost |
| Abstraction on | SMT-LIB tuning sample | 4.237 | 4.295 | one lost |
| Abstraction on | generated tuning set | 0.594 | 0.705 | two lost |
| Port of the rewriter | SMT-LIB tuning sample | 4.280 | 4.215 | 148 to 149 of 250; 3 gained, 2 lost near the limit |
| Port of the rewriter | generated tuning set | 0.210 | 0.186 | |
| Port of the rewriter | Bitwuzla test files | 0.069 | 0.065 | |
| Findings of the review of the rewriter | SMT-LIB tuning sample | 4.243 | 4.217 | 149 to 150 of 250; other sets unchanged |

- **Algebraic decisions.** The commits name identities that the new rules decide and that neither Bitwuzla nor Z3 solved in 30 s at 16 and 32 bits: `udiv(x, y) * y + urem(x, y) = x` (remainder by quotient); `x * y = (x | y) * (x & y) + (x & ~y) * (~x & y)` and carry-save adders of up to 5 words (SiMBA basis; Bitwuzla solves one carry-save file of 4 words by its circuits in 8 s); `sdiv(x, y) * y + srem(x, y) = x` and the `smtaxiombvsdiv` and `smtaxiombvsrem` files of the tests of Bitwuzla at 16, 32 and 64 bits (case split); `(x * y) << 1 = x * (y << 1)` (slices). The reference solvers are Bitwuzla 0.9.1 and Z3 5.1.0 of the pinned nixpkgs (shell `smt`). `urem(a, b) < b` for a divisor that is not 0, from the lemmas of the abstraction and `umod_lt` of Lean, decides `uremsimp32` of the tests of Bitwuzla, which Z3 solves and Bitwuzla does not in 30 s.
- **Rejected: the clauses of Bitwuzla.** `bench sat` runs CaDiCaL on folders of clause files with several seeds, and `sc-bv FILE --write-cnf=PATH` writes ours. The clauses of Bitwuzla against ours, over 42 files and 5 seeds: the sums are 331 and 357 s with a deviation of 18 and 25 s, so the difference is not above the noise. Taking over its order of the input bits and of the operands of a product cost more than it gained: PAR-2 on the SMT-LIB tuning sample 4.201 to 4.253, on the generated tuning set 0.192 to 0.220, on the files of the Bitwuzla tests 0.064 to 0.051. The encoding stays as it is. It changes when a measurement on a held-out set shows a gain above the noise of the seeds.
- **Rejected: the exclusive or as a gate.** The full adder of the circuits writes its carry from an inner node of the exclusive or, so the if-then-else rule of `Aig::clauses` does not apply and an exclusive or costs 3 variables and 9 clauses in place of 1 and 4. Three variants, each against the present code, on 1,000 files of the SMT-LIB release (seed 3, disjoint from the other samples, 5 s, old and new run at the same time, 95 % bootstrap interval of the mean PAR-2 difference over the files): the clauses of an exclusive or whose inner node is used elsewhere written as 4 clauses, +0.050 (-0.013 to +0.115), 7 files gained and 13 lost; the exclusive or as a node kind of the graph, +0.005 (-0.072 to +0.084), 16 gained and 15 lost; and that with the carry as 6 majority clauses, -0.069 (-0.144 to +0.006), 21 gained and 9 lost. On the 703 files that reach the SAT solver the intervals are -0.17 to +0.16, -0.10 to +0.12 and -0.20 to +0.01. The clauses of 40 files that take 0.3 to 30 s, summed, have 0.83, 0.86 and 0.71 of the variables and 0.89, 0.91 and 0.84 of the clauses, and CaDiCaL needs 1.10, 1.34 and 1.32 times the conflicts (geometric mean of the medians over 5 seeds; intervals 0.76 to 1.57, 1.08 to 1.75, 1.02 to 1.85), so the smaller clauses do not give fewer conflicts. Five files of `brummayerbiere2` (`smulov2bw080` to `160`) go from 0.3 s to over 5 s in every variant: CaDiCaL needs 160 conflicts for `smulov2bw080` with our clauses, 3,585 with the 4 clauses and more than 25,000 with the majority clauses, for each of 5 seeds, so the cause is the structure and not the seed. The graph with an exclusive-or node also loses the two-level rules for an and of an exclusive-or node.
- **Local search.** The commit that runs it before the circuits gives no number. Its test decides each random formula with and without it.
- **Limits in counts.** Each limit was added for a case that used unbounded work: a product of 200 000 variables asked for more than 30 GB of polynomial rows; $n$ equalities over the partial sums of one sum took $n^2$ steps; a term of 60 levels that each use the one below twice took $2^{60}$ steps; a slice lifted to the full width made 1.3 million terms for a formula of 4800. The tests assert a count of terms.

### Crates

Checked with `cargo deny` (all pass) and on crates.io on 2027-01-02.

| Crate | Use | Licence | Latest release | Workspace crates that declare it (sc-bv included) | Against |
|---|---|---|---|---|---|
| `hashbrown` 0.17.1 | `HashTable<u32>` of the term store and the graph: rows are found by hash and compared in the row store | MIT or Apache-2.0 | 0.17.2, 2026-11-22 | 6 | `std` `HashMap` keeps a key per entry, a copy of the row; the table stores the 4-byte row number and takes the hash from the row |
| `rustc-hash` 2.1.3 | `FxHasher` for the tables | MIT or Apache-2.0 | 2.1.5, 2026-12-15 | 3 | the default hasher of `std` is built for hostile keys, and the keys here are small integers (not timed) |
| `num-bigint` 0.5.1 | decimal and hex literals, division and remainder of wide values in `value.rs` | MIT or Apache-2.0 | 0.5.1, 2026-07-05 | 2 | a big-number crate on GMP needs a C library; own long division is more code to test than the values are worth |
| `nix` 0.31.3 | `getrusage` of the child processes for the CPU time of the solver; signals and `poll` of the benchmark supervisor | MIT | 0.32.0, 2026-11-17 | 2 | `std` has no call for the CPU time of children |
| `tempfile` 3.27.0 | one folder for each solver call | MIT or Apache-2.0 | 3.27.0, 2026-03-11 | 28 | a name made by hand can clash and is not removed when a call fails |

The licences are those of the crates' manifests as `cargo deny` reads them. The last column is the reasoning for the choice; the alternatives were not timed.

### Tests of the limit

`tests/it/limits.rs`: a formula over each of the four limits gives `SBV0004` that names the count, a formula inside the default limits is decided, a product of 4096 bits stops with a graph of exactly the cap, and the arena keeps the first count over its limit. The reader stops at the limit of its terms and limbs (`parse_with`). A product of 512 bits and a divider of 256 bits ask for fewer than a few rows of nodes after the graph is full (`Aig::refused`). With the checks in `solve_with`, the check of the reader or the exit of the product and the divider taken out, the tests of that part fail.

## Held-out comparison

Two samples of 250 files each from the non-incremental `QF_BV` files of the SMT-LIB release 2025, drawn by `bench sample` (equal shares by family, files up to 1 MiB, no look at any solver). The tuning sample was used to choose between versions. The held-out sample was never used for that; one early run on it showed a defect that was fixed, and the families where it lost were known. The version is fixed before the first run (commit 5ce60204f). All three solvers run at the same time, 3 processes each, on a shared host with 28 threads and a load average of 73 to 131. CPU seconds of the process tree; for `sc-bv` the writing of the proof is in the time, its check is not. No solver gave an answer against the `:status` of a file, and no two solvers disagreed.

| Sample | Limit | Runs | Solver | Solved | PAR-2 |
|---|---|---|---|---|---|
| held out | 5 s | median of 3 | `sc-bv` | 173 | 3.399 |
| held out | 5 s | median of 3 | Bitwuzla 0.9.1 | 169 | 3.543 |
| held out | 5 s | median of 3 | Z3 5.1.0 | 154 | 4.201 |
| held out | 30 s | 1 | `sc-bv` | 199 | 14.018 |
| held out | 30 s | 1 | Bitwuzla 0.9.1 | 200 | 14.007 |
| held out | 30 s | 1 | Z3 5.1.0 | 176 | 19.170 |
| tuning | 30 s | 1 | `sc-bv` | 168 | 20.896 |
| tuning | 30 s | 1 | Bitwuzla 0.9.1 | 170 | 21.076 |
| tuning | 30 s | 1 | Z3 5.1.0 | 153 | 24.249 |

`sc-bv` and Bitwuzla are level. The difference of the PAR-2 means (`sc-bv` minus Bitwuzla) has a 95 % bootstrap interval over the files that contains 0 in each row: -0.41 to 0.13 at 5 s, -1.61 to 1.63 and -1.86 to 1.62 at 30 s. They solve different files: at 30 s, 17 files only `sc-bv` and 20 only Bitwuzla, 5 of them with products and remainders of 512 bits, which the abstraction of wide operators solves.

## Revisit when

- An engine that keeps its state between calls exists and the SMT-LIB sample shows a gain with the abstraction: it goes on by default.
- The held-out comparison shows a set where a rule that only decides costs more time than it saves: its limit drops.
- A command calls the solver: its row in `docs/capabilities.toml` is then set, and the limits of `Options::caps` are reviewed against real formulas.
