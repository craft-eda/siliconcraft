---
title: Multiplier architecture
description: The one description of how a `*` and a sum of several terms are built, bit by bit, that synthesis follows and the gold model of the equivalence check follows in structure.
---

## Decision

A `*` is built in a named architecture. One architecture exists, `dadda_bk`: partial products (Baugh-Wooley rows for two sign extensions, canonical signed digits for a constant), a Dadda counter tree [@dadda65] and a Brent-Kung adder [@brentkung82]. Synthesis lowers every `mul` in it (`sc-synth`, `lower/mul.rs` and `lower/arith.rs`), and the gold model of the equivalence check builds every `*` in it by default (`sc-equiv-model`, `blast/mul.rs`). The two are written apart from this page; neither reads the other's code. They differ in one way: synthesis reads the form of a product from flags of the Word IR (below), the gold model still reads it from the literals of its operands (`blast/mul.rs`, `sign_width`: a top literal repeated twice or more that is not 0, and constant bits). The page is our own description of what synthesis builds; its parts are published methods (cited below), but the order rules are ours. So the page fixes the structure only: the function of the gold `*` is checked on its own, against the array and the integer product (Evidence), and a fault of the page that both sides share would fail those tests.

The reason is the proof. A product built as an array on one side and as a counter tree on the other shares no internal point but the operands and the result. A SAT sweep of the lowered product against ripple rows takes about 8 times longer for each further bit of width (the sweep tests of `sc-synth`, `tests/it/lower_mul.rs`, which stay at 8 x 8 or less for that reason). Built the same way, every counter of one side has a counter of the other with the same function, the sweep merges them one by one, and the product costs the proof about what an adder costs. A checker that rebuilds the reference multiplier in the architecture synthesis used does the same.

The architecture only decides the structure, never the function: every architecture computes the product modulo $2^w$. A gold model built in an architecture that synthesis did not use is still correct; it can only make the proof slower or leave it undecided. The array (`array`) stays in the gold model for cross-checks, chosen by the knob `equiv.gold_mul`. The sums that contain a product follow the same rule, in the section [Sums](#sums).

Two passes change what a sum is built of, and both are off by default. `legalize_booth` writes a product as the rows of its radix-4 Booth digits ([Booth rows](#booth-rows)). `tree_arrival` builds the counter tree of a sum again from the arrival times of its bits ([The tree from arrival times](#the-tree-from-arrival-times)). Each records what it did, and the golden side of `synth.check` repeats it from the record and proves it, so the two sides still share the rows and the counters. With both off the netlist is the one of `dadda_bk`, bit for bit.

## The operator

`mul` has two operands `a` and `b` of width $w \ge 1$ and a result of width `w`, the low `w` bits of the product. Signed and unsigned products are the same function at this width. The operands are bit vectors, bit 0 first, after any sign or zero extension. A bit is a literal: the constant 0, the constant 1, or a signal (possibly complemented).

The form of a product is read from flags of the Word IR, never from the literals of the operands. A factor is stated as a constant when its op is a `const`; it is stated as a sign extension of its $n$ low bits, $n < w$, when it is a `sext` op of an $n$ bit value, or when it is a factor of a `macc` term whose extension is `sext` and it has $n$ bits. A lone `mul` reads the ops that define its operands; a `macc` term reads its `ext` and the ops of its factors. A sign extension that the RTL wrote as bits (`{{k{x[n-1]}}, x}`) is made a `sext` by the canonicalize rule `concat_sext`; a literal that is only constant or repeated after lowering states nothing, so it gets the unsigned form. The form is chosen in this order:

1. `b` is a `const`: the constant form, with `x = a`, `c = b` (a narrower constant is extended by the extension of its term);
2. `a` is a `const`: the constant form, with `x = b`, `c = a`;
3. both factors are stated sign extensions: the Baugh-Wooley form on their $n$ and $k$ bits;
4. otherwise the unsigned form (a zero extension is unsigned).

Where the two sides can pick different forms: items 2 and 3 are chosen on the gold side from literals. A value that is a sign extension or a constant only as bits (a literal that repeats or is constant after lowering, and not stated by a `sext` op, a `const` op or a term `ext`) is signed or constant to the gold model and unsigned to synthesis. A stated extension of a value that itself has repeated top bits gets a smaller $n$ on the gold side. The function is the same; only the proof gets slower, because the two sides then share fewer internal points.

The canonicalize rules `concat_sext` (a top bit repeated above its value, also of a part of a value, so an arithmetic shift right by a constant) and `sext_of_sext` state the extensions that RTL writes as bits, and a factor that is a `sext` or `zext` of a `const` is read as that constant, so the two readings agree on RTL idioms.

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

Digits at `i >= w` are not made. `s_k` is `x` shifted up by `k` with constant 0 bits below, `w` bits, and `~v` complements every bit of `v`.

`lower` builds every `mul` by a constant as the matrix: for each digit in ascending position, every bit `i` of `s_k` (complemented for `-1`) is placed at column `i`, and for a `-1` the constant $2^0$ is added; the result is the sum of the matrix. It makes no choice. The pass `expand_mul` (stage `lower`, after `csa_merge`) rewrites a `mul` that `csa_merge` left alone with up to two digits as Word ops that `lower` makes of one fixed form each, by the number of digits (the rule that the lowering applied before the pass). The forms are, with the digits in ascending position:

- no digit: the result is 0;
- one `+1` at `k`: `s_k` (a shift [@bernstein86], no gate);
- one `-1` at `k`: the adder of `0` and `~s_k` with carry-in 1;
- `+1` at `k1` and `+1` at `k2`: the adder of `s_k1` and `s_k2`, carry-in 0;
- one `+1` at `k1` and one `-1` at `k2` (in either order): the adder of `s_k1` and `~s_k2` with carry-in 1;
- any other list (three or more digits, or two `-1` digits, which occur when a carry past the top is dropped: `c = 11` at `w = 4` is `-1` at 0 and `-1` at 2): the matrix of `m = w` columns.

The pass takes the second to fifth lines (`shl`, `neg` of a `shl`, `add` and `sub` of two `shl` ops) instead of the matrix; the other lists stay the matrix. A choice by the count of gates is described and measured on the page [Word optimisation](/design/frontend-and-synthesis/word-optimisation/).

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

The carries of a stage are not counted again in the same stage. The `out` list of the last column is dropped (the carries past the top column). A full adder takes `x, y, z = b_at, b_(at+1), b_(at+2)` in that order and has the inner point `t = x ^ y`, the sum `t ^ z` and the carry `x & y | z & t`; a half adder of `x, y = b_at, b_(at+1)` has the sum `x ^ y` and the carry `x & y`. The order matters for `t`, which is an internal point too. A constant bit in a column takes part like any other bit: counters are made on it. A side may fold the gates of a counter with a constant input; folding never changes the function of a sum, a carry or `t`. A full adder with a constant 1 as its third input is built as the xnor of `x` and `y` (its sum) and `x | y` (its carry), by both sides; the inner point `t` of a full adder with a constant 1 is `x ^ y`, as before.

So the structure is fixed by the column heights alone: which counter takes which bits depends on the number of bits in each column, not on their values.

## The adder

The adder of `a` and `b` (`w` bits each) with a carry-in `cin` is the Brent-Kung prefix adder [@brentkung82]:

- positions: when `cin` is not the constant 0, position 0 is the carry-in (`g = cin`, `p = 0`) and bit `i` is position `i + 1`; otherwise bit `i` is position `i`. `M` is the number of positions. A bit position has `g = a_i & b_i` and `p = a_i ^ b_i`.
- the prefix operator `(g, p) o (g', p') = (g | p & g', p & p')`, the left operand the more significant group;
- up-sweep: for `D = 1, 2, 4, ...` while $D < M$, for `i = 2D - 1, 4D - 1, ...` below `M`: cell `i` becomes `cell(i) o cell(i - D)`;
- down-sweep: `D` starts at the smallest power of two with $2D \ge M$ (1 when $M \le 2$); for `D` from there down to 1, halving, for `i = 3D - 1, 5D - 1, ...` below `M`: cell `i` becomes `cell(i) o cell(i - D)`;
- after both sweeps cell `i` holds the group `(G, P)` of positions `0..=i`. The carry into position `q` is the `G` of cell `q - 1` (0 for `q = 0`), and sum bit `i` is `p ^ carry` at the position of bit `i`.

The carry into a position passes through at most $2 \lceil \log_2 M \rceil - 1$ prefix operators. Only the gates that a sum reads need to exist, and constants fold; neither changes the function of a cell, which is the group generate and propagate of its range.

## Sums

A sum of several terms, or a sum with a product, is one counter tree and one final adder in synthesis (`sc-synth`, `lower/tree.rs`), never a chain of adders: the sum modulo $2^w$ does not depend on where the carries are resolved. The gold model builds the same tree (`sc-equiv-model`, `blast/fuse.rs`, `Rules::fuse_sums`, on by default). Without it the gold side is the product followed by separate adders, and the product shares no counter with the fused tree of the netlist: its counters sit in other columns. The rules, in the order that decides which counter takes which bits:

- A tree has a root, an `add`, `sub` or unary `-` that no `add`, `sub` or unary `-` (or constant shift under one) reads. A value inside it has exactly one reader and all columns of the tree. Readers are every use of the value: operands of any node that is read itself, ports, register data and controls (clock, enable, synchronous and asynchronous reset and its value), latch and clock gate inputs, instance connections, the pins of library cells, and the nodes that the clock recognition takes out of the logic. The gold builder does not count a net that only has a name (`logic unused = sum[34];`). A value that any of them reads is never inside a tree. The gold builder is given that list by its caller, the encoder of the check; a builder with no such list builds no tree.
- Collecting goes in operand order. `add` takes all its operands. `sub` takes the first and then the second with the sign flipped; unary `-` flips the sign. `mul` is a product with its sign and shift. A shift by a constant adds to the shift (a total of $w$ or more drops the addend). A zero or sign extension of a value with fewer bits than the tree has columns is one addend with its extension. When that value is an `add`, `sub`, unary `-`, `mul` or constant shift with one reader and its integer value provably lies in $[0, 2^n)$ (for a sign extension $[-2^{n-1}, 2^{n-1})$), with $n$ its width, the extension is exact and the value joins the tree: the extension of the $n$ bit value is that integer, so its terms are terms of the outer tree (the join below). Everything else is a plain addend. Wiring that changes nothing (a one-operand concatenation, an extract of the whole width, a replication once) is no node: the collection looks through it. The gold builder also looks through an extract of the low bits of an `add`, `sub`, unary `-`, `mul` or constant shift that nothing else reads: RTL computes in the width of an `int` and assigns to fewer bits, and `elaborate` has made that op narrow, so it is in the tree of the Word IR.
- The exact extension join. The bound is the sign-off's own code (`blast/fuse/join.rs`), never the synthesis bound: the signed interval (minimum and maximum) of the integer that the join emits, over the tree of the extended value only. An `add` is the sum of the intervals of its operands, a `sub` the difference, a unary `-` the negation, a constant shift the interval times $2^k$, a constant its value, a narrower value under an extension its own range (an inner tree under its own extension when that tree fits its width), any other leaf every pattern of its width. Every leaf is read with exactly the extension that the join emits: the join's own, or that of its `Ext` node. A product is bounded only when both factors are constants or zero extensions of strictly narrower values (the form whose rows are the unsigned rows of the factor bits), by the four corners of the factor intervals; a product of factors the builder could read as sign extensions has no bound. A constant factor inside the join is built at the width of the columns (its canonical signed digits are those of its value zero extended to the columns, not of its own $n$ bits, whose digits drop the carry past the top bit), so the bound and the rows read the same value. A constant shift by the width of its value or more is no node of the tree: it is a leaf. Values are 128 bit integers with checked operations, and a tree of 120 bits or more has no bound. A value whose bound needs more than its own tree stays an addend (a missed join, never a wrong result). Nothing is decided from a range fact of another pass.
- A tree with three addends or a product is built; with fewer plain addends the op stays an adder.
- Rows go in addend order. A bit $i$ of a plain addend is at column $i$ plus the shift; a subtracted bit is the complemented bit and a borrow $-2^c$ in the constant; the top bit of a sign extension counts with the negative weight. A product by a constant is the shifted copies of the other factor at the canonical signed digits of the constant. A product of two sign extensions is the Baugh-Wooley rows with the two sign rows subtracted and no constant row of its own (the borrows come through the subtraction), rows of $a$ first; any other product is the unsigned rows, with the columns from $w$ dropped. A constant 0 bit is dropped and a constant 1 bit joins the constant.
- The constant is one integer modulo $2^w$, placed as one 1 at the end of each column whose bit is set. The Dadda stages of [One stage of the tree](#one-stage-of-the-tree) follow, with a full adder that has a constant 1 input built as the xnor and the or of its two other inputs, and the Brent-Kung adder of rows 0 and 1.

**The columns.** In a check against the Word IR the tree of the gold model has one column for each low bit of the root that something reads (`Rules::read_bits_only`). The $n$ low bits of a sum, a difference, a product and a shift to the left depend on the $n$ low bits of the operands only, so these columns are right without the others. RTL computes a sum in more bits than it keeps, `(35'(a) + 35'(b) + 35'(p))[33:0]` for example, and `elaborate` makes the ops of the Word IR as narrow as their readers allow. In the 34 columns the extensions of the source are nothing, and the product `p` behind one is in the tree on both sides. In all 35 columns it is an addend with a final adder of its own on the gold side, and the two sides share no counter of the sum. A product outside a tree is cut to its read bits in the same way. What is read goes backwards through wiring, sums, differences, products and shifts to the left only; any other op reads all bits of its operands, because the x of its result can depend on their values. The bits of a root that nothing reads are fresh free inputs of the gold model. Were one read all the same, a claim about it would fail and not hold. For the same reason a conditional or a select whose arms are all one signal is that signal (`seq.rs`, `fold_known`): a `case` that gives a variable its default again puts such a choice between a product and its sum. In a check of a netlist gold has all columns of the source. With them `cvfpu.full` is proved against its netlist with 41,414,631 units of work, 4,668 s of CPU with 6 threads.

The x rail follows the chain, in every bit of the root whether it is read or not: the root is x, in every result bit, when an x bit sits in a bit of an addend or in any bit of a product factor. The one exception is a constant shift that sits directly on an addend: the bits it pushes out of the width carry no x. The x of an `add`, `sub` or unary `-` is one literal for all its bits, so a shift above such a node never drops it, whatever the position of the x in its operands. A shift of the width or more drops the addend, and its x with it; its operand is still read as an operand of the shift, so a z there is refused (`EQV0311`) as in the chain. In the two-valued encoding each result bit that may be x is a fresh free input, as for the other arithmetic operators.

## Booth rows

The pass `legalize_booth` (`sc-synth`, `legalize_booth.rs`; stage `lower`, after `csa_merge` and `expand_mul`) writes a product of two factors that are no constants as the rows of its radix-4 Booth digits [@macsorley61], plain terms of a `macc`. `lower` makes a `macc` of plain terms one counter tree and one final adder, so the rows reach the same tree as the AND rows and `lower` still makes no choice. The choice reads the cells of the target, so the pass is a `legalize_*` pass. The knob `synth.word.legalize_booth.rows` turns it on (off by default).

- The digits. The multiplier `y` of `k` bits is read as a two's complement number, with a 0 on top when it is unsigned. Digit `i` is $d_i = y_{2i-1} + y_{2i} - 2 y_{2i+1}$, with $y_{-1} = 0$. The factor with fewer digits is the multiplier. A digit whose column is at or above the width is not made.
- The rows. The multiplicand `x` of `n` bits is extended to $R = \min(w, n + 2)$ bits. The complement comes first: `t = x ^ neg`, with `neg` the top bit of the window, once per row, and `t2` is `t` shifted up by one with `neg` in bit 0. The row is `(one & t) | (two & t2)`. So bit `j` of a row is one AND-OR of four signals, one cell of the AND-OR-invert class, the XOR of a bit is shared by two neighbouring row bits, and a path from the selects crosses one cell. The carry-in of a row, `neg` when the digit is not 0, is a plain term at the column of the row. The sign bit of a row weighs negative in the tree [@bewick94].
- The choice (`synth.word.legalize_booth.mode`: `auto`, `always`, `never`). `auto` estimates the delay of the sum both ways with the cells of the library: $T_{and} = d(and2) + stages(h_{and}) \cdot d_{fa}$ and $T_{booth} = d(xor2) + d(select) + stages(h_{booth}) \cdot d_{fa}$, with `stages(h)` the stages of a Dadda tree of height `h` [@dadda65], $d_{fa}$ the full adder from its slowest input to the sum, and the heights counted from the rows of the sum. It takes the product when $T_{booth} + m \cdot T_{and} \le T_{and}$, with $m$ the share that `margin_pct` gives in percent (0 by default). A library without the cells gives unit delays and the note `SYN1732`. The note `SYN1733` gives both estimates of the first products of a run.
- The record and the proof. The stage records the settings and the delays of the estimate with the design. The golden side of `synth.check` runs the same pass with them, so it makes the same choices whatever the knobs and the library say at check time. It then proves each rewritten product from the Word IR before and after the pass and from nothing else of the pass (`booth_prove.rs`): the factors are the factors of the term, each row with its carry-in is the digit times `x` on every value of its window (a linear form over the bits of `x`), and the digits sum to `y`. No step builds a circuit or calls a solver. A product that is not proved stays a product on the golden side (`SYN1734`) and the comparison decides.
- Cost and parallelism. One scan per module in parallel; the edits are serial and edit-sized. The proofs run in parallel by product, in product order.

## The tree from arrival times

Lowering has no arrival times and no choices, so every counter tree it makes is the Dadda tree of the table. A `macc` op, which states a sum of plain and product terms, is one such tree: the rows of all its terms (products as partial-product rows, the Baugh-Wooley form for sign extended factors, a constant factor as signed digits) in one matrix, then the Dadda tree and the final adder of the table, with the record of its addends on the `Sum` region. The pass `tree_arrival` of the stage `datapath` (`sc-opt`, `datapath/tree.rs`; `sc-synth`, `tree_arrival.rs` and `tdm.rs`; knob `datapath.tree`, off by default) builds the counter tree of a sum region again from the time each bit is ready in a trial map, before the choice of the adder architecture. Lowering never does. The plan is the Three Dimensional Method [@oklobdzija96, section 3], in the form of three-greedy choices that Stelling et al. state [@stelling98, section 2.5]:

- The bits of one weight are a list sorted by ready time. The columns go from the least significant up; the inputs of a column are its own bits and the carries of the column below.
- A full adder takes the three earliest bits, the latest of them on its fastest pin; its sum goes back into the list and its carry into the next column. A half adder takes the two earliest first when the column has the parity that needs one: in the paper the column has an even number of inputs and the carry of its last adder goes straight to the final adder; here that carry is an input of the next column, so the rule reads an odd number of inputs above two. A late bit therefore meets only the last counters.
- 4:2 compressors are not used (no cell of the usable libraries), and the final adder is the one of the table.
- The counts are Dadda's on the array of partial products: $n^2 - 4n + 3$ full adders and $n - 1$ half adders, the count that Stelling et al. give for any wiring of the method (table 1 of [@stelling98]). On an add chain with room for the carries the full adders are the same and the half adders are fewer (one per column of the odd parity; a Dadda stage takes more). Where the carries leave the matrix (narrow sums, ragged heights) the counts differ.
- The delays of the counters are parameters of the method (the paper: they "can have any value", fixed by the technology and the circuit). A `CounterModel` holds the time from each input pin to the sum and to the carry of a full adder and of a half adder, read from the smallest full adder and half adder cell of the library (`CounterModel::from_lib`, the arcs at the gain of the cover). The three signals of a full adder go to the pins by the least finish time, which puts the latest on the fastest pin. The counter model of the gate-level counters (`CounterModel::gates`, half units of an XOR) is for the tests.
- The mapper wires the symmetric inputs of a full adder or half adder cell by the arrival of its leaves, the latest on the fastest pin (the delay cover, page "Technology mapping"). `tdm::apply` makes the gates in the order of the plan; the mapper binds the pins, so the order of the gate numbers does not decide which leaf is on which pin. `apply` refuses a plan that does not fit the inputs given or cannot be ordered.
- A Wallace tree [@wallace64] with the columns ordered by arrival (`tdm::wallace`) is a row of the bench and nothing else.

### The pass

- The sites. A site is a `Sum` region with the record of its addends, one adder region inside it (its final adder), every operand role the record names and an intact boundary. Any other sum region is left as lowered and counted by reason (`SYN1417`).
- The matrix of a plan. The rows are placed again from the record and the role literals, by the placement the lowering uses, with one difference: every bit a row places stays a bit of its column, a constant and a folded partial product too. The column heights then depend on the record alone and never on the values of the literals. Logic optimisation runs between the lowering and the pass and can make a role literal a constant on the netlist side only; a plan that counted values would not fit the matrix of the golden side.
- The judgement. The plan and the Dadda tree the region has are timed in the same counter model on the same arrivals (the counters from the full adder and half adder cells of the library; a counter with no cell as its gates, `SYN1418`; no timed gates, no plan, `SYN1419`). A plan is taken only when it is strictly earlier; a tree that gains nothing is kept.
- The rebuild. The counters of the plan are built in the region, then the adder of the table, and the roles of the final adder are set so the adder choice that follows reads a normal adder region. Each rebuilt region is checked against the region it replaces (`SYN1415` on a difference, `SYN1416` when the check left outputs open).
- The record and the proof. The plan of each rebuilt region (column heights, counters by input, the two rows) is stored with the design. The golden side of `synth.check` matches a plan to its own sum by module, width and addends, builds the counters of the plan on its own matrix and proves the tree as it proves every tree. The record is a claim and is never trusted: a plan that does not fit is not built (`SYN1735`) and the sum is the Dadda tree; a tree that is not proved is chained adders (`SYN1736`). A wrong match costs shared points and never a verdict.
- Cost and parallelism. The plans are made in parallel by site. The rebuild is serial in site order; it is sized by the gates of the rebuilt regions. The pass runs its own trial map, because the adder choice must time the rebuilt rows.

### Evidence of the arrival tree

- Counts, delay and function (`tree_row::tests`, `tdm::tests`): the counts are Dadda's for every width from 3 to 64 bits; with equal arrivals the tree is no slower than Dadda in the counter model on the array of every width and on add chains of 3 to 20 rows; in counter levels it is deeper on some widths (the method minimises the delay, not the level count); every tree adds every pattern of a case of up to 16 input bits (arrays, an add chain with a late row, a product plus a late addend) and the plan builds the same gates every time (the plan is serial, so this is no measure of thread-count independence). A late row of an eight-row sum is ready no later than with Dadda for a lateness of 1 to 4 counter delays, and sooner from 2; the wiring by index (the fault `tdm.by_index`) is slower than Dadda on some width and than the arrival tree at every lateness. The `MUTATE:` pass case of the fault comes with the pass that calls the builder.
- `bench arith --trees` (a command that is gone; last present at commit `0981630cd9`) (sky130 hd, the M1 cell line at gain 4, no wire, the region cover; every row is checked against the sum of its terms; one counter delay is 705 ps, the sum of the full adder from its slowest pin). Equal arrivals, the `n` by `n` array alone:

| bits | Dadda delay (ps) | arrival delay (ps) | delay ratio | area ratio | AIG levels (Dadda, arrival) |
|---:|---:|---:|---:|---:|---:|
| 8 | 2857 | 2792 | 0.977 | 1.000 | 17, 15 |
| 16 | 4121 | 3924 | 0.952 | 1.000 | 25, 23 |
| 24 | 4820 | 4664 | 0.968 | 1.000 | 29, 27 |
| 32 | 5346 | 5074 | 0.949 | 1.000 | 33, 29 |
| 53 | 6076 | 5893 | 0.970 | 1.000 | 37, 35 |
| 64 | 6166 | 6117 | 0.992 | 1.000 | 37, 37 |

  The tree is faster than Dadda at every width, in the counter model and mapped, and of the same area.
- Skewed arrivals, one operand late by 1 to 4 counter delays (delay and area ratio to Dadda):

| case | 1 | 2 | 3 | 4 |
|---|---|---|---|---|
| 8 rows of 16 bits, one late | 0.820, 0.987 | 0.737, 0.987 | 0.647, 0.991 | 0.653, 1.038 |
| 8 rows of 32 bits, one late | 0.820, 0.993 | 0.737, 0.993 | 0.647, 0.996 | 0.653, 1.055 |
| 16 by 16 array plus a late addend | 0.943, 1.015 | 0.929, 0.994 | 0.808, 0.975 | 0.733, 0.951 |
| 32 by 32 array plus a late addend | 0.838, 0.960 | 0.853, 0.953 | 0.781, 0.949 | 0.724, 0.942 |
  The Wallace rows are 1.4 to 2.6 times slower than Dadda on the array and 1.1 to 1.2 times slower on the rows, and 3.5 to 12 percent larger than Dadda on the array.
  The Wallace rows are 1.2 to 2.3 times slower than Dadda on the array and 1.1 times slower on the rows, and between 5 percent smaller and 7 percent larger than Dadda on the array.
- Stelling et al. [@stelling98] show that the three-greedy choice gives the lexicographically smallest carry vector of a column, that the heuristic does not always give the optimum Three Dimensional circuit of a whole multiplier and is near it in delay, and that a search finds better trees for the whole multiplier up to 40 bits. Their search and the optimal single-column sum are not built here: the tree is the heuristic.

### Evidence in the flow

Inputs: three designs of the open benchmark set on two open kits, through synthesis and placement to the legal, optimised placement (`bench corpus pnr`, stop after legalisation, 16 threads, flow of commit `f06cd4d47e`), at target periods around the least period of each design: ASAP7 `cv32e40p.default` at 990, 1000 and 1010 ps; ASAP7 `ibex.minimal` at 693, 697, 700, 703 and 707 ps; sky130 `ibex.minimal` at 6435, 6500 and 6565 ps. The period is the target less the worst setup slack; each number is the median of the points of its row. Booth rows are `mode = always`.

| kit, design | arm | period (ps) | area (um²) | period | area |
|---|---|---:|---:|---:|---:|
| ASAP7, `cv32e40p.default` | both off | 1065.9 | 2873.2 | | |
| | Booth rows | 1054.7 | 2800.7 | -1.1 % | -2.5 % |
| | arrival tree | 1034.6 | 2845.1 | -2.9 % | -1.0 % |
| | both | 1034.0 | 2837.0 | -3.0 % | -1.3 % |
| ASAP7, `ibex.minimal` | both off | 1115.3 | 2061.0 | | |
| | Booth rows | 1132.5 | 2035.7 | +1.5 % | -1.2 % |
| | arrival tree | 1116.9 | 2090.9 | +0.1 % | +1.5 % |
| | both | 1136.7 | 2041.1 | +1.9 % | -1.0 % |
| sky130, `ibex.minimal` | both off | 7090.7 | 130954.3 | | |
| | Booth rows | 7033.9 | 126138.5 | -0.8 % | -3.7 % |
| | arrival tree | 6972.5 | 128817.3 | -1.7 % | -1.6 % |
| | both | 7118.3 | 126496.3 | +0.4 % | -3.4 % |

- The points of one row spread by 2 to 6 % of the period (ASAP7 `ibex.minimal`, both: 1102.8 to 1171.2 ps; sky130 `ibex.minimal`, Booth rows: 6948.7 to 7241.8 ps), as much as the differences of the medians.
- Booth rows make the area smaller in all three cases, by 1.0 to 3.7 %. The period gets shorter in one case with both passes, longer on ASAP7 `ibex.minimal`, and stays within the spread on sky130.
- Under `mode = auto` the estimate takes the product of `ibex.minimal` on both kits (`SYN1733`: heights 19 and 12), also on ASAP7, where the placed result with it is slower. The estimate does not separate the cases, so both passes are off by default.
- With both knobs off the synthesised netlist is the netlist of the flow without the passes, byte for byte: `ibex.minimal` on both kits and `cv32e40p.default` on ASAP7.
- `synth.check` proves every output in all 22 runs of the two rows with the arrival tree (5985 outputs of `ibex.minimal`, 6619 of `cv32e40p.default`; none unproved, none different), and in the runs with Booth rows alone. No plan of the record is refused or left unproved on the golden side. One sum of `cv32e40p.default` with Booth rows is not proved by the proof of the tree (`SYN0132`); it is chained adders on the golden side, and the comparison proves its outputs.

## Scope

The gold model builds a sum that is not a tree (two plain addends, or a value with another reader) with its own adders, as synthesis does.

## The x rails

The architecture builds the value of the product. The x rule of the gold model does not depend on it: when any operand bit is x, every result bit is x (IEEE 1800-2023 11.4.3), one x literal for all bits, as for the other arithmetic operators ([Semantics](/design/equivalence-check/semantics/)).

## Evidence

- Form from flags (`sc-synth`, corpus synth, sky130, base fbf2dd0fb1 against the change; `synth.check` equal on all four): cv32e40p and cvfpu.fp32_fma identical; ibex.full lower AND -0.18%, XOR -1.9%, final area -0.37%; ita.default lower AND -0.39%, final area -0.12%. The correlate critical path is +0.63% on ibex.full and +2.1% on ita.default; on ita it is a difference between identical copies after map and buffering, not a product form.

- The gold `dadda_bk` equals the gold array and the integer product on every input up to 8 x 8 bits (every pair of unsigned operands, sign extensions, zero extensions and constant 1 extensions of every width, and every constant on either side), and on 1024 random patterns each at 17, 32, 34 and 64 bits (columns of 64 reach the targets 42 and 63) (`sc-equiv-model`, `tests/it/blast_mul.rs`). A wrong Baugh-Wooley constant fails it.
- Both sides are compared with this page on fixed widths (the unsigned and the Baugh-Wooley forms; the constant form and the adder with a carry-in are covered by the equality tests only): a reference written from this page in each test simulates the operands on 64 patterns and gives the signature of every counter sum and carry, of every carry of the adder; the test of each side requires each of those signatures among the nodes it built (`sc-equiv-model`, `tests/it/blast_mul.rs`; `sc-synth`, `tests/it/lower_mul.rs`). A wrong order of the bits a counter takes moves a signature, and the test fails (`a_wrong_counter_order_moves_the_points`); so does a half adder taken at `n = d + 2` in the gold builder, which the equality test does not see.
- With this gold the equivalence check proves every output of `ibex.minimal`, `cv32e40p.default`, `cva6.default`, `ibex.full` and `cvfpu.full` against our netlists ([Evidence](/design/equivalence-check/cones/#evidence)).

## Evidence of the sums

- The fused gold sum equals the chain of two-operand ops and integer arithmetic for every shape of the rules (plain, `sub`, unary `-`, constant shifts including a shift of the width and shifts above an `add`, `sub` or `-`, zero and sign extensions, unsigned products, constant factors, products of sign extensions with the sum of their widths below, at and above $w$, a repeated addend, a value with another reader). Every input is enumerated up to 8 bits for the shapes with at most 18 input bits (the two-operand ones) and up to 6 bits for the three-operand ones, the rest at the larger widths on random patterns, and every shape on random patterns at 9 to 64 bits; the whole set of tests of the page takes about 8 s on 8 threads (`sc-equiv-model`, `tests/it/rules_fuse.rs`). The x rails equal the chain bit for bit on random sparse x and on every single x bit of every input. A z operand is refused as in the chain, also on an addend that a shift drops. A chain of 20000 additions is planned on a thread with 512 KiB of stack. Four sums have their circuit pinned, so a change of the order of the addends or of the rows shows. Nine seeded faults of the builder each fail a named check (`tests/it/mutations.rs`): the borrow dropped, the addends in reverse order, the first row of each product dropped, the sign bit weighed positive, the x of the product factors dropped, the x of a shifted-out bit counted, one free input shared by the result bits, no look through wiring, and the signals read outside the nodes ignored.
- Synthesis and the gold model find the same trees: the same widths and the same addends in the same order, for sixteen sums written once as an expression and built as Word IR and as a gold model (`sc-app`, `tests/it/fuse_drift.rs`).

## What would change it

- A mapped delay of the arrival tree above Dadda's with equal arrivals: the model of the counters, the tie-break of equal arrival times or the order of the gates changes.
- A second architecture in synthesis (Booth recoding of a higher radix, a Wallace tree, another final adder): it gets a name and its own section here, and the gold model gets the same builder.
- An estimate of `legalize_booth` that takes Booth rows only where the placed result wins, on every design of the open benchmark set: `synth.word.legalize_booth.rows` goes on by default, and `datapath.tree` with it where the pair wins.
- A plan of the arrival tree that the golden side cannot build or prove on a benchmark design: the record or the matrix of the plan changes, not the budget of the proof.
- A logic optimisation that removes the internal points of the tree: the shared points are then gone from the netlist and the architecture no longer helps the proof.
- A change of the collection or row rules in synthesis: the gold builder and the drift test change with it.
