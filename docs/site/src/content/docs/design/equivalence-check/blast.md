---
title: Bit-blaster
description: The formally proved step from operators on words to clauses, its theorems, what stays trusted and what the proof costs.
---

[sc-blast](/crates/sc-blast/) turns operators on words into gates and gates into clauses [@tseitin68]. **Its module `proved` is formally proved.** Lean checks this theorem about the Rust code that we compile:

```lean
theorem blast_sound {I W P g} (h : Run I W P g) (value : I32 → Bool) :
    ∃ a, (∀ l ∈ I, bit a l = value l) ∧ (∀ k ∈ W, Satisfies a k) ∧ ∀ f ∈ P, f a
```

`Run I W P g` holds for the gates `g` that come from `Gates::new` by any sequence of calls, the refused ones included. `I` are the inputs, `W` the clauses written, and `P` says for each call of an operator what its result is. In words: for each value of the inputs there is an assignment that satisfies every clause written, and in which each result has the value of its operator. So a formula with a model has a model as clauses too.

The [LRAT checker](/design/equivalence-check/lrat/) says that clauses have no model. Both together say that the formula has none:

```mermaid
flowchart LR
  caller["caller"] -->|"words, operators"| gates["sc-blast, proved"]
  gates -->|"clauses"| checker["sc-lrat, proved"]
  gates -->|"clauses"| solver["SAT solver"]
  solver -->|"LRAT proof"| checker
  checker -->|"refuted"| caller
```

## What is proved

| Theorem | Says |
|---|---|
| `blast_sound` | See above. For words of every width: `add` is the sum and `mul` the product of `BitVec`, modulo 2^width. |
| `inputs_distinct` | The literals of `input` are different from each other, so each input can have any value. |
| `write_sound` | `write` returns when the sink does, and gives it clauses of the gates only. |
| `write_problem` | The same with the checker of `sc-lrat` as the sink. |
| `refuted_roots` | When that checker says refuted, and each clause of its problem is one of the gates or the unit clause of a root, the roots are never true together, for any value of the inputs. |
| `calls_return`, `new_returns` | Each call returns, whatever its arguments are. |

The axioms of each theorem are the three of Lean: `propext`, `Classical.choice` and `Quot.sound`.

Not proved, but tested for all operand values at small widths: that the clauses are strong enough to refute a wrong value, and that a call with good operands is not refused. An error there makes an answer "not refuted", never a wrong "refuted".

## What is trusted

- Lean, Charon, Aeneas with its models of the Rust library [@aeneas22], and `rustc`, as for the LRAT checker.
- The definitions in `ScBlast/Spec.lean` and `ScLrat/Spec.lean`.
- The caller: that its formula is the sequence of calls it made, that the roots are its assertions, and its implementation of `Sink`. The theorems model the sink of `sc-lrat` as `add_problem` with `is_ok`.

## How it works

The variable `v` is the output of the gate at place `v` of a list, and the operands of a gate come before it. This is the whole invariant. It makes the proof short: values of the inputs extend to all variables by one induction over the list, and every other theorem speaks about an assignment in which each gate holds.

- **Literals** are signed numbers, as the LRAT checker takes them. The variable 1 is always true, so a constant is a literal.
- **Gates** are `and`, `xor`, `ite` and `maj`, each with its own clauses: an XOR of three ANDs has nine clauses in place of four. Constant, equal and opposite operands make no gate. Equal gates are not shared.
- **Clauses** of a gate are numbered, and a caller asks for the gates it wants. Fewer clauses say less, so leaving some out is sound. Gates and clauses come in turns.
- **Circuits**: `add` is a ripple carry out of `xor` and `maj`, `mul` adds one row for each bit of the second operand, as the bit-blaster of Lean does [@lean4-bitblast]. The low bits of a row are constants and make no gate.

The theorems about words are first proved for natural numbers (`value`): a loop keeps `sum + 2^i * carry = x mod 2^i + y mod 2^i`, and the modulus comes in once at the end.

## Decisions

**An own proof.** `ordeal` 0.39.3 (Apache-2.0) has a bit-blaster proved through Aeneas for 35 operators [@ordeal-repo]. It needs other versions of Lean and Aeneas, has its own LRAT checker in the same file, and has AND gates only. Its proof states bits and lists and takes 16 lines for a line of Rust. Ours takes 3.7:

| Part | Rust | Lean | of it mathematics |
|---|---|---|---|
| gates, errors, limits | 161 | 365 | 0 |
| clauses and `write` | 90 | 197 | 0 |
| `ite_word` | 13 | 48 | 0 |
| `add`, `add_carry` | 19 | 95 | 15 |
| `mul` | 27 | 139 | 30 |
| specification, theorems, `value` | 0 | 299 | 15 |
| all | 310 | 1143 | 60 |

Lines without comments and blank lines; the split of the last column is by hand. The cost is in the loops and the refused calls, about 45 lines of Lean for each loop, and not in the arithmetic.

**No sharing of equal gates.** It needs a table or a hint that is compared, and the theorem does not need it. A user whose formulas have many equal parts would change this.

What would change these decisions: a user whose solver is much slower on these clauses than on those of its own encoder, or an operator whose proof by hand costs more than a port.
