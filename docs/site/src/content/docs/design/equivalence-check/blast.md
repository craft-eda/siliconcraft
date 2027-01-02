---
title: Bit-blaster
description: The formally proved step from operators on words to clauses, its theorems, what stays trusted and what the proof costs.
---

[craft-blast](/crates/craft-blast/) turns operators on words into gates and gates into clauses [@tseitin68]. **Its module `proved` is formally proved.** Lean checks this theorem about the Rust code that we compile:

```lean
theorem blast_sound {I W P g} (h : Run I W P g) (value : I32 → Bool) :
    ∃ a, (∀ l ∈ I, bit a l = value l) ∧ (∀ k ∈ W, Satisfies a k) ∧ ∀ f ∈ P, f a
```

`Run I W P g` holds for the gates `g` that come from `Gates::new` by any sequence of calls, the refused ones included. `I` are the inputs, `W` the clauses written, and `P` says for each call of an operator what its result is. In words: for each value of the inputs there is an assignment that satisfies every clause written, and in which each result has the value of its operator. So a formula with a model has a model as clauses too.

The [LRAT checker](/design/equivalence-check/lrat/) says that clauses have no model. Both together say that the formula has none:

```mermaid
flowchart LR
  caller["caller"] -->|"words, operators"| gates["craft-blast, proved"]
  gates -->|"clauses"| checker["craft-lrat, proved"]
  gates -->|"clauses"| solver["SAT solver"]
  solver -->|"LRAT proof"| checker
  checker -->|"refuted"| caller
```

[craft-bv](/design/platform/bit-vector-solving/) uses it as an option: `Encoding::Proved` makes the clauses of the simplified formula with one store, and the proof checker gets them from the store, so an `unsat` is checked from the simplified formula on.

## What is proved

| Theorem | Says |
|---|---|
| `blast_sound` | See above. For words of every width, each operator on words is the operation on `BitVec` of Lean (the table of the operators below). |
| `inputs_distinct` | The literals of `input` are different from each other, so each input can have any value. |
| `write_sound` | `write` returns when the sink does, and gives it clauses of the gates only. |
| `write_problem` | The same with the checker of `craft-lrat` as the sink. |
| `refuted_roots` | When that checker says refuted, and each clause of its problem is one of the gates or the unit clause of a root, the roots are never true together, for any value of the inputs. |
| `calls_return`, `wires_return`, `new_returns` | Each call returns, whatever its arguments are. |

The operators on words, and what the theorem says about their results:

| Function | Value |
|---|---|
| `ite_word(c, t, e)` | `if c = 1#1 then t else e` |
| `add`, `sub`, `mul`, `neg` | `a + b`, `a - b`, `a * b`, `-a` |
| `add_carry(a, b, c)` | `a + b` plus the bit `c` |
| `and_word`, `or_word`, `xor_word`, `not_word` | `a &&& b`, `a \|\|\| b`, `a ^^^ b`, `~~~a` |
| `eq`, `ult`, `ule`, `slt`, `sle` | `a == b`, `a.ult b`, `a.ule b`, `a.slt b`, `a.sle b` |
| `shl`, `lshr`, `ashr` | `a <<< b`, `a >>> b`, `a.sshiftRight b.toNat`; the amount has a width of its own |
| `udivrem(a, b, q, r)` | `if b = 0#n then q else a / b`, and `if b = 0#n then r else a % b` |
| `concat(a, b)`, `extract(a, l, n)` | `a ++ b`, `a.extractLsb' l n` |
| `zero_extend(a, n)`, `sign_extend(a, n)` | `a.setWidth n`, `a.signExtend n` |

The axioms of each theorem are the three of Lean: `propext`, `Classical.choice` and `Quot.sound`.

Not proved, but tested for all operand values at widths 0 to 4 and random ones at 63, 64, 65 and 128 bits: that the clauses are strong enough to refute a wrong value, and that a call with good operands is not refused. An error there makes an answer "not refuted", never a wrong "refuted".

## What is trusted

- Lean, Charon, Aeneas with its models of the Rust library [@aeneas22], and `rustc`, as for the LRAT checker.
- The definitions in `ScBlast/Spec.lean` and `ScLrat/Spec.lean`.
- The caller: that its formula is the sequence of calls it made, that the roots are its assertions, and its implementation of `Sink`. The theorems model the sink of `craft-lrat` as `add_problem` with `is_ok`.

## How it works

The variable `v` is the output of the gate at place `v` of a list, and the operands of a gate come before it. This is the whole invariant. It makes the proof short: values of the inputs extend to all variables by one induction over the list, and every other theorem speaks about an assignment in which each gate holds.

- **Literals** are signed numbers, as the LRAT checker takes them. The variable 1 is always true, so a constant is a literal.
- **Gates** are `and`, `xor`, `ite` and `maj`, each with its own clauses: an XOR of three ANDs has nine clauses in place of four. Constant, equal and opposite operands make no gate. Equal gates are not shared.
- **Clauses** of a gate are numbered, and a caller asks for the gates it wants. Fewer clauses say less, so leaving some out is sound. Gates and clauses come in turns.
- **Circuits**: the sum is a ripple carry out of `xor` and `maj`, and the difference is the sum with the negated word and a carry. The product adds one row for each bit of the second operand, as the bit-blaster of Lean does [@lean4-bitblast]; the low bits of a row are constants and make no gate. A comparison is the carry of a difference alone, and a signed one turns it when the signs differ. A shift has one stage for each bit of the amount that is worth less than the width, and the other bits choose the fill. The division is a restoring one: the remainder gets the next bit of the dividend and loses the divisor when that fits.
- **A divisor of zero** gives two words that are operands. A caller for which such a quotient is free gives new inputs, and one for SMT-LIB gives all ones and the dividend.

The theorems about words are first proved for natural numbers (`value`): a loop keeps `sum + 2^i * carry = x mod 2^i + y mod 2^i`, and the modulus comes in once at the end. Shifts and bitwise operators are proved bit by bit.

## Decisions

**An own proof.** `ordeal` 0.39.3 (Apache-2.0) has a bit-blaster proved through Aeneas for 35 operators [@ordeal-repo]. It needs other versions of Lean and Aeneas, has its own LRAT checker in the same file, and has AND gates only. Its proof takes 16 lines for a line of Rust. Ours takes 4.2:

| Part | Rust | Lean |
|---|---|---|
| gates, errors, limits | 161 | 365 |
| clauses and `write` | 90 | 197 |
| `ite_word` | 13 | 48 |
| `add`, `add_carry` | 23 | 105 |
| `mul` | 27 | 139 |
| bitwise operators | 47 | 139 |
| `sub`, `neg` | 8 | 52 |
| `eq` | 13 | 67 |
| comparisons | 36 | 167 |
| `concat`, `extract`, the extensions | 31 | 121 |
| shifts | 60 | 247 |
| `udivrem` | 43 | 250 |
| specification, theorems, words and bits | 0 | 445 |
| all | 552 | 2342 |

Lines without comments and blank lines. The cost is in the loops and the refused calls, about 45 lines of Lean for each loop, and not in the arithmetic. The proofs for division, shifts and comparisons in `ordeal` have 2288, 2105 and 1298 lines.

**No sharing of equal gates.** It needs a table or a hint that is compared, and the theorem does not need it. A user whose formulas have many equal parts would change this.

**An XOR and a majority as gates.** The size and the time of the solver were measured against a second encoder with the same circuits on an and-inverter graph with sharing, two-level rules and clauses for if-then-else. It is the one of the [bit-vector solver](/design/platform/bit-vector-solving/), a port of Bitwuzla 0.9.1 [@bitwuzla-cav23]. Gates without the inputs, and clauses with two and with three literals:

| | gates | clauses of 2 and 3 | gates, graph | clauses of 2 and 3, graph |
|---|---|---|---|---|
| sum, 8 bits | 22 | 2, 97 | 47 | 90, 53 |
| sum, 16 bits | 46 | 2, 209 | 103 | 202, 109 |
| sum, 32 bits | 94 | 2, 433 | 215 | 426, 221 |
| sum, 64 bits | 190 | 2, 881 | 439 | 874, 445 |
| product, 8 bits | 106 | 84, 328 | 172 | 318, 211 |
| product, 16 bits | 466 | 300, 1596 | 844 | 1630, 931 |
| product, 32 bits | 1954 | 1116, 7012 | 3724 | 7326, 3907 |
| product, 64 bits | 8002 | 4284, 29364 | 15628 | 31006, 16003 |
| sum, 64 bits, a constant with two ones | 125 | 124, 314 | 186 | 368, 192 |
| sum, 64 bits, the constant 0xB7.. | 125 | 124, 314 | 141 | 188, 282 |
| product, 64 bits, a constant with two ones | 91 | 2, 419 | 208 | 412, 214 |
| product, 64 bits, the constant 0x11.. | 1410 | 30, 6495 | 3225 | 6390, 3315 |
| product, 64 bits, the constant 0xB7.. | 4442 | 92, 20468 | 10164 | 20142, 10443 |

CaDiCaL 3.0.1 with `--shrink=0`, five seeds, a limit of 60 s that no run reached, on a host with a load of 24 to 92. Conflicts (the mean over the seeds of the sum over the formulas) and CPU time:

| Formulas | number | conflicts | CPU | conflicts, graph | CPU, graph |
|---|---|---|---|---|---|
| `x * y = y * x` negated, 6 to 10 bits | 5 | 897889 | 19.3 s | 874986 | 18.5 s |
| distributivity negated, 4 to 7 bits | 4 | 124749 | 2.0 s | 217701 | 4.0 s |
| a chain against a tree of sums, 8 to 32 bits | 6 | 87707 | 0.8 s | 218716 | 2.5 s |
| product of two primes, 16 to 38 bits | 13 | 113432 | 4.3 s | 143420 | 5.7 s |
| product equal to a prime, 16 to 32 bits | 7 | 39033 | 1.1 s | 42137 | 1.4 s |
| sum and product equal to constants | 12 | 398 | 0.0 s | 356 | 0.0 s |
| all | 47 | 1263210 (sd 49090) | 27.6 s (sd 1.4) | 1497316 (sd 27394) | 32.1 s (sd 1.0) |

The geometric mean of the ratio of conflicts is 0.76, with an interval of two standard errors from 0.63 to 0.91. The gain is in distributivity and in sums. The other families are within the noise: two encodings with the same gates and another order of literals differ by 30 % on the products of two primes.

One change at a time, over the same formulas:

| Encoding | conflicts | ratio to the graph |
|---|---|---|
| as it is | 1263210 | 0.76 |
| equal gates shared | 1228057 | 0.68 |
| each partial product right before its adder | 1214360 | 0.75 |
| the carry from two ANDs and an OR | 1301434 | 0.78 |
| the same, and each XOR from three ANDs | 1525643 | 1.06 |

So the XOR with its own four clauses makes the difference for the solver, and the majority makes the clauses fewer. Limits: small formulas, sums and products only, one solver, and none of the rewriting that a word-level solver does before its circuits. The graph was used without the order that its multiplier gives to the operands, which makes `x * y` and `y * x` one circuit.

What would change these decisions: a user whose solver is much slower on these clauses than on those of its own encoder, or an operator whose proof by hand costs more than a port.
