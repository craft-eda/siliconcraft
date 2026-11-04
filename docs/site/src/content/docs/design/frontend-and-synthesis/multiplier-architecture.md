---
title: Multiplier architecture
description: The one description of how a `*` is built, bit by bit, that synthesis and the gold model of the equivalence check both follow.
---

## Decision

A `*` is built in a named architecture. One architecture exists, `dadda_bk`: partial products (Baugh-Wooley rows for two sign extensions, canonical signed digits for a constant), a Dadda counter tree [@dadda65] and a Brent-Kung adder [@brentkung82]. Synthesis lowers every `mul` in it (`sc-synth`, `lower/mul.rs` and `lower/arith.rs`), and the gold model of the equivalence check builds every `*` in it by default (`sc-equiv-model`, `blast/mul.rs`). The two are written apart from this page; neither reads the other's code. The page is our own description of what synthesis builds; its parts are published methods (cited below), but the order rules are ours. So the page fixes the structure only: the function of the gold `*` is checked on its own, against the array and the integer product (Evidence), and a fault of the page that both sides share would fail those tests.

The reason is the proof. A product built as an array on one side and as a counter tree on the other shares no internal point but the operands and the result. A SAT sweep of the lowered product against ripple rows takes about 8 times longer for each further bit of width (the sweep tests of `sc-synth`, `tests/it/lower_mul.rs`, which stay at 8 x 8 or less for that reason), and on ibex-small (gold array, engine `both`, 1500 s) the induction proved 168 of 428 outputs, against all 428 with the multiplier result cut on both sides ([Search](/design/equivalence-check/search/)). Built the same way, every counter of one side has a counter of the other with the same function, the sweep merges them one by one, and the product costs the proof about what an adder costs. A checker that rebuilds the reference multiplier in the architecture synthesis used does the same.

The architecture only decides the structure, never the function: every architecture computes the product modulo $2^w$. A gold model built in an architecture that synthesis did not use is still correct; it can only make the proof slower or leave it undecided. The array (`array`) stays in the gold model for cross-checks, chosen by the knob `equiv.gold_mul`.

## The operator

`mul` has two operands `a` and `b` of width $w \ge 1$ and a result of width `w`, the low `w` bits of the product. Signed and unsigned products are the same function at this width. The operands are bit vectors, bit 0 first, after any sign or zero extension. A bit is a literal: the constant 0, the constant 1, or a signal (possibly complemented).

Every test on this page ("a constant", "the same literal", "the complement") is a test on the literals each side has, never on their functions. The two sides reach the operator through different readings of the RTL (synthesis after its Word IR passes and structural hashing, gold from the RTL without folding), so an operand can be a constant or a repeated literal on one side only. The two sides then choose different forms or place different bits; the proof only gets slower.

The form is chosen from the literals of the operands, in this order:

1. every bit of `b` is a constant: the constant form, with `x = a`, `c = b`;
2. every bit of `a` is a constant: the constant form, with `x = b`, `c = a`;
3. both operands are sign extensions: the Baugh-Wooley form;
4. otherwise the unsigned form.

`a` is a sign extension of its `n` low bits when its top bit `t` is not the constant 0, the top `r` bits are all `t` with $r \ge 2$, and $n = w - r + 1$. So $n < w$, and a constant 1 run counts. The constant 0 does not, so a zero extension is unsigned.

## Folding of a partial product

A partial product `a_i & b_j` is folded before it is placed: it is the constant 0 when either bit is 0 or one is the complement of the other, the other bit when one bit is 1, and `a_i` when the two are the same literal. Otherwise it is a new AND of the two.

## The matrix

The bits of a sum are kept in a matrix of `m` columns, column `c` of weight $2^c$, and an integer constant `K` modulo $2^m$. Placing a bit `l` at column `c`:

- `c >= m`: dropped;
- `l` is the constant 0: dropped;
- `l` is the constant 1: $K = K + 2^c$ modulo $2^m$;
- otherwise `l` is appended at the end of column `c`.

Adding a constant $2^c$ to the matrix is $K = K + 2^c$ modulo $2^m$.

The order in which the bits of a column were placed is part of the architecture: the tree takes them in that order.

## The unsigned form

`m = w`. For `i` from 0 to `w - 1`, and inside that for `j` from 0 to $w - 1 - i$, the folded `a_i & b_j` is placed at column `i + j`. The result is the sum of the matrix.

## The Baugh-Wooley form

`a` is a sign extension of its `n` low bits and `b` of its `k` low bits [@baughwooley73]. $m = \min(w, n + k)$. For `i` from 0 to `n - 1`, and inside that for `j` from 0 to `k - 1`, with $i + j < m$: the folded `p = a_i & b_j` is placed at column `i + j`, complemented when exactly one of $i = n - 1$ and $j = k - 1$ holds. A complemented constant 0 is the constant 1, so it goes into `K`. Then the constants $2^{k-1}$, $2^{n-1}$ and $2^{n+k-1}$ are added, each only when its column is below `m`. The sum of the matrix gives `m` bits; result bits `m` to `w - 1` are copies of bit `m - 1`.

## The constant form

`c` is the constant operand, `x` the other one, both `w` bits. The digits of `c` are its canonical signed digits [@reitwiesner60; @avizienis61], computed from bit 0 up with a carry `y` (0 at the start), with `c_w = 0`:

- `t = c_i + y`;
- `t = 0`: no digit, `y = 0`;
- `t = 2`: no digit, `y = 1`;
- `t = 1` and `c_(i+1) = 1`: the digit `-1` at `i`, `y = 1`;
- `t = 1` and `c_(i+1) = 0`: the digit `+1` at `i`, `y = 0`.

Digits at `i >= w` are not made. `s_k` is `x` shifted up by `k` with constant 0 bits below, `w` bits, and `~v` complements every bit of `v`. With the digits in ascending position:

- no digit: the result is 0;
- one `+1` at `k`: `s_k` (a shift [@bernstein86], no gate);
- one `-1` at `k`: the adder of `0` and `~s_k` with carry-in 1;
- `+1` at `k1` and `+1` at `k2`: the adder of `s_k1` and `s_k2`, carry-in 0;
- one `+1` at `k1` and one `-1` at `k2` (in either order): the adder of `s_k1` and `~s_k2` with carry-in 1;
- any other list (three or more digits, or two `-1` digits, which occur when a carry past the top is dropped: `c = 11` at `w = 4` is `-1` at 0 and `-1` at 2): a matrix of `m = w` columns. For each digit in ascending position, every bit `i` of `s_k` (complemented for `-1`) is placed at column `i`, the bits of `s_k` from 0 up, and for a `-1` the constant $2^0$ is added. The result is the sum of the matrix.

## The sum of a matrix

1. For every column `c` from 0 up where bit `c` of `K` is 1, the constant 1 is appended at the end of column `c`. (This is the only way a constant enters a column at the start.)
2. While the tallest column has more than 2 bits: one stage with the target `d`, the largest number of the series `d_1 = 2`, $d_{j+1} = \lfloor 1.5\, d_j \rfloor$ (2, 3, 4, 6, 9, 13, 19, 28, 42, 63, ...) that is below the height of the tallest column.
3. Row 0 is bit 0 of every column and row 1 bit 1, the constant 0 where a column is shorter. The result is the adder of row 0 and row 1 with carry-in 0.

## One stage of the tree

The columns are visited from 0 up. `in` is the list of carries that the stage made in the column before (empty for column 0). For a column with bits `b_0, b_1, ...` (its height `h`):

- `n = h + len(in)`, `at = 0`, `sums` empty, and `out` (the carries for the next column) empty;
- while `n > d` and `h - at >= 2`:
  - when `n = d + 1` or `h - at < 3`: a half adder of `b_at, b_(at+1)`; `at = at + 2`, `n = n - 1`;
  - otherwise: a full adder of `b_at, b_(at+1), b_(at+2)`; `at = at + 3`, `n = n - 2`;
  - its sum is appended to `sums` and its carry to `out`;
- the column of the next stage is `b_at, b_(at+1), ...` (the bits no counter took), then `in` in order, then `sums` in order.

The carries of a stage are not counted again in the same stage. The `out` list of the last column is dropped (the carries past the top column). A full adder takes `x, y, z = b_at, b_(at+1), b_(at+2)` in that order and has the inner point `t = x ^ y`, the sum `t ^ z` and the carry `x & y | z & t`; a half adder of `x, y = b_at, b_(at+1)` has the sum `x ^ y` and the carry `x & y`. The order matters for `t`, which is an internal point too. A constant bit in a column takes part like any other bit: counters are made on it. A side may fold the gates of a counter with a constant input; folding never changes the function of a sum, a carry or `t`.

So the structure is fixed by the column heights alone: which counter takes which bits depends on the number of bits in each column, not on their values.

## The adder

The adder of `a` and `b` (`w` bits each) with a carry-in `cin` is the Brent-Kung prefix adder [@brentkung82]:

- positions: when `cin` is not the constant 0, position 0 is the carry-in (`g = cin`, `p = 0`) and bit `i` is position `i + 1`; otherwise bit `i` is position `i`. `M` is the number of positions. A bit position has `g = a_i & b_i` and `p = a_i ^ b_i`.
- the prefix operator `(g, p) o (g', p') = (g | p & g', p & p')`, the left operand the more significant group;
- up-sweep: for `D = 1, 2, 4, ...` while $D < M$, for `i = 2D - 1, 4D - 1, ...` below `M`: cell `i` becomes `cell(i) o cell(i - D)`;
- down-sweep: `D` starts at the smallest power of two with $2D \ge M$ (1 when $M \le 2$); for `D` from there down to 1, halving, for `i = 3D - 1, 5D - 1, ...` below `M`: cell `i` becomes `cell(i) o cell(i - D)`;
- after both sweeps cell `i` holds the group `(G, P)` of positions `0..=i`. The carry into position `q` is the `G` of cell `q - 1` (0 for `q = 0`), and sum bit `i` is `p ^ carry` at the position of bit `i`.

The carry into a position passes through at most $2 \lceil \log_2 M \rceil - 1$ prefix operators. Only the gates that a sum reads need to exist, and constants fold; neither changes the function of a cell, which is the group generate and propagate of its range.

## Scope

`add` of three or more operands goes through the same matrix and tree in synthesis, but this page covers `*` only; the gold model builds other sums with its own adders.

## The x rails

The architecture builds the value of the product. The x rule of the gold model does not depend on it: when any operand bit is x, every result bit is x (IEEE 1800-2023 11.4.3), one x literal for all bits, as for the other arithmetic operators ([Semantics](/design/equivalence-check/semantics/)).

## Evidence

- The gold `dadda_bk` equals the gold array and the integer product on every input up to 8 x 8 bits (every pair of unsigned operands, sign extensions, zero extensions and constant 1 extensions of every width, and every constant on either side), and on 1024 random patterns each at 17, 32, 34 and 64 bits (columns of 64 reach the targets 42 and 63) (`sc-equiv-model`, `tests/it/blast_mul.rs`). A wrong Baugh-Wooley constant fails it.
- Both sides are compared with this page on fixed widths (the unsigned and the Baugh-Wooley forms; the constant form and the adder with a carry-in are covered by the equality tests only): a reference written from this page in each test simulates the operands on 64 patterns and gives the signature of every counter sum and carry, of every carry of the adder; the test of each side requires each of those signatures among the nodes it built (`sc-equiv-model`, `tests/it/blast_mul.rs`; `sc-synth`, `tests/it/lower_mul.rs`). A wrong order of the bits a counter takes moves a signature, and the test fails (`a_wrong_counter_order_moves_the_points`); so does a half adder taken at `n = d + 2` in the gold builder, which the equality test does not see.
- ibex-small (the gold RTL of `ibex_top` against our sky130 netlist of `bench synth-area`, no cut, `dadda_bk`, engine `both`, 1500 s, the default conflict budgets, `equiv.checker = own`, load average 20 at the start and 14 at the end): `equivalent`, 428 of 428 outputs proved and certified (the array gave 168 of 428 on the same inputs and budgets). Round 1 of the induction: 106 calls, 93 counterexamples, none out of conflicts, 573 candidates dropped; 3 rounds, 4115 lemmas. Induction 89 s, certificate check 675 s, the whole run 789 s, peak RSS 353 MiB. The model has 618836 AND gates and 6224 latches.

## What would change it

- A second architecture in synthesis (Booth recoding, a Wallace tree, a timing-driven tree, another final adder): it gets a name and its own section here, and the gold model gets the same builder.
- A logic optimisation that removes the internal points of the tree: the shared points are then gone from the netlist and the architecture no longer helps the proof.
