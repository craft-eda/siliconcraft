---
title: craft-lrat
description: The formally proved LRAT proof checker.
---

Layer 0. It has no dependency.

`craft-lrat` checks LRAT proofs of unsatisfiability. Its module `proved` is **formally proved**: Lean checks the theorem

```lean
theorem refuted_sound {F A c} (h : Run F A c) (r : proved.Checker.is_refuted c = ok true) :
    Unsatisfiable F
```

In words: when the checker says that the problem is refuted, the clauses that it was given as the problem have no satisfying assignment. The theorem is in `lean/ScLrat/Theorems.lean` of the crate and `./dev .#proof cargo xtask proof prove craft-lrat` checks it. The proved part ends at the functions of `src/proved.rs`.

- `proved`: `Checker` with `add_problem`, `add_derived`, `follows`, `delete` and `is_refuted`. Clauses and hints come as slices. RUP steps only. Proved.
- `reader`: `check_proof` reads binary LRAT and gives the steps to a checker. Not proved and not trusted: the checker checks each step.

Design page: [LRAT checker](/design/equivalence-check/lrat/).
