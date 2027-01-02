# craft-lrat

An LRAT proof checker for the answer `unsatisfiable` of a SAT solver, **formally proved**. For the
module `src/proved.rs`, as it is compiled, Lean checks the theorem

```lean
theorem refuted_sound {F A c} (h : Run F A c) (r : proved.Checker.is_refuted c = ok true) :
    Unsatisfiable F
```

In words: when the checker says that the problem is refuted, the clauses that it was given as the
problem have no satisfying assignment. The theorem is in `lean/ScLrat/Theorems.lean`,
`lean/ScLrat/Spec.lean` defines each word in it, and this command checks both against the source:

```sh
./dev .#proof cargo xtask proof prove craft-lrat
```

The proved part ends at the functions of `src/proved.rs`. `src/reader.rs`, which reads the binary LRAT
format, and `src/error.rs`, which has the texts of the errors, are not proved. They need no trust: the
reader can only give steps to the checker, and the checker checks each one.

## What is proved

| Theorem | Says |
|---|---|
| `refuted_sound` | When `is_refuted` is true, the clauses that `add_problem` took have no satisfying assignment. |
| `derived_sound` | Each clause that `add_derived` took follows from the problem, also after it was deleted. |
| `follows_sound` | A clause for which `follows` answers `Ok` follows from the problem. |
| `calls_return` | Each call returns, whatever its arguments are: no panic, no overflow, no endless loop. |
| `new_returns` | The same for `Checker::new`. |

They hold for each sequence of calls, those that were refused included. The axioms are the three of
Lean (`propext`, `Classical.choice`, `Quot.sound`).

## What is not

- That a right proof is accepted. Steps with two or more literals that are not false in a hint, RAT
  steps and identifiers out of order are refused.
- That memory suffices. Lean has no allocation that fails.
- The tools, which are trusted: Lean with its kernel, Charon and Aeneas, which translate the Rust to
  Lean, the models of the Rust library that come with Aeneas (here `Vec`, slices, integers and
  `Result`), and `rustc`.
- That the caller gives the right problem.

The crate has no dependency and no `unsafe`.
