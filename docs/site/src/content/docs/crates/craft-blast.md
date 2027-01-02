---
title: craft-blast
description: The formally proved bit-blaster.
---

Layer 0. It has no dependency.

`craft-blast` turns operators on words of literals into gates, and gates into clauses. Its module `proved` is **formally proved**: Lean checks the theorem

```lean
theorem blast_sound {I W P g} (h : Run I W P g) (value : I32 → Bool) :
    ∃ a, (∀ l ∈ I, bit a l = value l) ∧ (∀ k ∈ W, Satisfies a k) ∧ ∀ f ∈ P, f a
```

In words: for each value of the inputs there is an assignment that satisfies every clause written, and in which the result of each operator has the value of the operator. The theorem is in `lean/ScBlast/Theorems.lean` of the crate and `./dev .#proof cargo xtask proof prove craft-blast` checks it. The proved part ends at the functions of `src/proved.rs`.

- `Gates`: `input` gives a variable of the caller. `and`, `or`, `xor`, `ite` and `maj` take and return literals.
- Operators on words, lowest bit first: `ite_word`, `add`, `add_carry`, `sub`, `neg`, `mul`, `udivrem`, `and_word`, `or_word`, `xor_word`, `not_word`, `shl`, `lshr`, `ashr`, and with a literal as the result `eq`, `ult`, `ule`, `slt` and `sle`.
- `concat`, `extract`, `zero_extend` and `sign_extend` make no gate.
- `clause` and `write` give the clauses of the gates that the caller names, to a `Sink`.

No other crate uses it. Design page: [Bit-blaster](/design/equivalence-check/blast/).
