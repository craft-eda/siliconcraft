---
title: Reference rule for wires
---

## Decision

There is one rule, number 1, from an [interconnect model file](/design/formats-and-io/interconnect-model/) to the capacitance and resistance of one piece of wire. All numbers of the rule are on this page, and none is in a file. A released rule never changes; another one gets another number. This one is not released yet.

In short: (1) drawn sizes become sizes in silicon. (2) For each pair of planes around the wire, a layer below and a layer above, the capacitance comes from solved patterns by width and gap, with corrections for what those hold constant. (3) Crossing wires are a part of a plane, and what is behind them the rest: the answer is a mean over the pairs of planes with these parts as weights.
(4) Ends, cuts and resistance are answers of their own. Section 10 has worked questions with their numbers.

Two readers agree when each number is the same to 1e-7 of the total of its part. Sums are taken in any order.

## 1. Question and answer

A piece on layer `m`, all sizes drawn, after `drawn_scale`:

| Given | |
|---|---|
| `length`, `width`, `mask` | The length counts for the resistance, and for rectangles on the next two layers |
| left, right | The `spacing` to the next metal, its `width` across our wire and its `mask`, or nothing. In the questions of section 9 a `width` that is not there means as wide as our wire |
| below, above | On the next routing layer: nothing, or crossing wires with `width`, `spacing` and the two `masks` of every second one; and their layer, when it stands for the next one. Or `metal`: all metal there as rectangles, drawn, each with `across`, `along` (section 6) and `mask`. They can lie beside, before or past the piece |
| second below, second above | How much of a solid plate the metal on the second routing layer is: a number from 0 to 1, or its rectangles (section 6) |
| third below, third above | The same for the third routing layer: a number, or the mean wires there, with `width` and `spacing`. No width is no metal, and no spacing a plate |
| stops | 0 to 2 ends of the metal: whether it is `at` the `start` or the `end` of the piece, its `width` there, its `run` (how long it has this width, seen from the end, over all pieces in line with the same two sides and not cut at this one; a pad at the end of a wire that is not as wide has its own run only), and the metal `ahead` with `gap`, `width`, `mask`, or nothing, for `longer`. For the charge also `metal`: all metal of `m` ahead of the end as rectangles like those of the next layers, drawn, but the ends that face this one longer by their own `longer`; and `stops`, for left and right: whether the neighbour there stops where this end does, within half the smallest spacing, or goes on past it. Without them nothing is ahead and both go on |
| density, temperature | Or no density |

**The answer** is an object with these keys, all there in every answer to a piece. Each number in it can be a *lack* instead, and takes nothing else with it, but `per_um` is one or the other as a whole:

| Key | Value |
|---|---|
| `per_um` | fF for each um: `left`, `right`, and `below`, `above`, each from target to value. The targets are all planes of that side by name, `ground` too, with 0 for one that gets nothing. Nothing above is no target. With `metal` also `wires below`, `wires above`: what each rectangle has of the value of its layer, in their order; an empty list for an empty list, and no such key without `metal` |
| `longer` | A list with um for each stop: how much longer the metal is than drawn |
| `ends` | A list for each stop: an object like `per_um`, in fF, with what the end adds to each target and to each rectangle of `metal`. With `metal` in the stop also `ahead`: the charge to each rectangle of that, in their order. A number can be below 0. The same lack as `per_um` when that is one |
| `ohm` | For the length |
| `marks` | A list of `word`, `where` (`below`, `above`, `wire`, `ends`) and `text`, free and without numbers. None twice. When `per_um` is a lack there are none of the piece and its ends, only those of the resistance, which is asked by itself |

The charge of the piece is `per_um` times its length and all of `longer`, and each number of `ends` is added to that of the same target. A lack is an object with `none` and `why`, free text:

| `none` | When |
|---|---|
| `absent` | The file has nothing for it: corner, layer, pair of masks, size of a cut, patterns, coefficients |
| `size` | A drawn width or spacing below the smallest of its layer (for the resistance only the width), or a capacitor outside its sizes (1e-9 um does not count); no metal or gap left in silicon, of our wire with its neighbours and ends or of crossing wires given by a width and a spacing (between rectangles it has a value, see section 6); a rectangle without a width or a length; a neighbour whose width is not above 0 or not finite; a question about the end of a neighbour where there is none |
| `range` | A width, gap or factor outside the solved ones, a table that is an `error` outside, a correction that leaves nothing, or numbers of the file that are too far apart for a finite answer: no answer is infinite or no number, and none stands for one that was lost on the way, like a 0 from a limit. Only files with numbers that no process has come here, and where a calculation overflows is up to a reader: one can have a number where another one has this lack, and neither is wrong |
| `unsolved` | Points without a result |

When several are true, any of them is right. A mask that the layer does not have, or a pair of masks without a table, is `absent` only for what reads a table by masks. The same holds for no mask on a layer that has masks and no `unmasked`. An entry for `all` pairs is not by masks: it holds for each mask, for one that the layer does not have, and for no mask. No limit is asked of the width of a stop.

| `word` | When |
|---|---|
| `beyond` | At the side of crossing wires: `W` or `c` is outside the points of `crossed` or `deep` that are read, a gap is below the first one (a gap above the last one, or none at all, is not outside), or `s` is below the first or above the last `cs`. With `metal` this is asked for each end of a piece that is read (section 6), with its `c` and its `s'`, which is never above the last one, and is below the first one also where `s` is 0 or less and no reach is looked up; when none is read, nothing is outside. At `ends`: the width of an end is outside its two widths. All these are sizes in silicon, and up to 1e-6 um beyond the first or the last point is not outside. At `wire`: a spacing below the smallest of the layer, for the resistance |
| `scaled` | Crossing wires are a mean and may be smaller than any drawn ones. Width and spacing are then multiplied by the same number until neither is below the limit of the layer |
| `replaced` | A wire that ends stands for the pin at a cut; a layer counts as the one that it stands for; a change is known for one extreme pair of planes only; a pair of planes with a weight of at most 0.01 has no value and is left out |
| `wide` | The drawn `width` of the piece is above the largest one of its layer. Crossing wires, rectangles and stops are not looked at |
| `nominal` | There is a density, and the capacitance is for the nominal thickness |

`where` is the side for crossing wires, for a layer there and for a pin, `ends` for a stop, and `wire` for all others: `wide`, `nominal`, a change that is known for one extreme pair only, a pair of planes that is left out, and the resistance.

```json
{"per_um": {"left": 0.0421, "right": 0, "below": {"m2": 0.0312, "m1": 0.0187, "ground": 0}, "above": {"m4": 0, "m5": 0.0371}},
 "longer": [0.004], "ends": [{"none": "absent", "why": "no patterns for ends"}], "ohm": 1.02,
 "marks": [{"word": "scaled", "where": "below", "text": "crossing wires smaller than drawn ones"}]}
```

Asked by themselves: the capacitance of a cut and of a capacitor, `{"fF": ...}`; the resistance of a wire or a via, `{"ohm": ...}`; how far a neighbour acts past its end, `{"um": ...}`. The question for the last one is a piece of our wire with `side`, `left` or `right`, `at`, where the neighbour ends along it in silicon, and `half`, which is `h` of section 7 or `null`; it says nothing about second and third layers. A cut has `marks` too, the others have none, and the value can be a lack. For a corner that the file does not have, this value is a lack; for a piece `per_um`, `ohm` and each entry of `longer` and `ends` are, and there are no marks.

At load a reader reports the records that no corner of the file needs, the records with points without a result, and for each pattern for `check` the error of its total, when the corner has the geometry of the set: the pattern is what that process makes of the drawn wire. A pattern for `check` does not count as one that no corner needs. The form of this report is free, and it is no part of an answer.

**Planes.** Routing layers are those with `role` `routing`, a metal, and no `stands_for`. Below `m` are those whose top is not above the bottom of `m`, and above `m` those whose bottom is not below its top. The planes of a side are the next three of them, by height away from `m`, and behind the last one the `ground` below, and nothing above. What is further out does not count. Where there is no second or third layer the question says so, and where there is one it says what is on it: anything else is `absent`. A layer of the file that a design does not use has no metal there: it is a plane without crossing wires or with the share 0.

A layer that stands for another is asked with patterns of its own, and counts its planes from its own height. As crossing metal it has its own limits and its own way to silicon, and then counts as the layer that it stands for.

## 2. Notation

`C(y; x)`, the **monotone cubic** through points [@fritsch84]: with `h[i] = x[i+1] - x[i]` and `d[i] = (y[i+1] - y[i]) / h[i]`, the slope at an inner point is 0 when `d[i-1] d[i] <= 0`, else `3 (h[i-1] + h[i]) / ((2 h[i] + h[i-1]) / d[i-1] + (h[i] + 2 h[i-1]) / d[i])`.
At an end, with `h0, d0` of the interval there and `h1, d1` of the one after it, `e = ((2 h0 + h1) d0 - h0 d1) / (h0 + h1)`; the slope is 0 when `e d0 <= 0`, `3 d0` when `d0 d1 <= 0` and `|e| > 3 |d0|`, else `e`. Two points give a line.
Between points with slopes `s0, s1` and `t = (x - x0) / h`: `(1-t)^2 ((1+2t) y0 + t h s0) + t^2 ((3-2t) y1 - (1-t) h s1)`.

**Over a grid** of widths and gaps: first `C` over the width, at each gap and for the lone wire. Then `C` over `1/gap`, where the lone wire is the point 0. So a gap beyond the last one has a value. A width outside the points of the record, or a gap below its first, is `range`; up to 1e-9 um beyond an end is that end. Each term is interpolated by itself, and sums are taken after that.

**Points without a result** are left out of the curve that they are on, and nothing else. A curve over the width whose points do not reach the width on both sides gives no point to the one over the gap. A curve over the gap that does not reach the gap, and any other lookup that needs a missing point, is `unsolved`. Patterns of ends count as a whole: a missing point in `stop`, or in the `full` beside it, makes each end of the layer `unsolved`; one in a `near` each end with `metal` on that side; and one in any `ahead` each end with metal ahead or with a neighbour that stops, whatever it needs of them.

**Blend**: `B(a, b; x)` is `a` for `x <= 1`, `b` for `x >= 2`, and `a + (x-1)(b-a)` between.

**Nothing on a side** is an infinite gap. What a curve over the gap has at its point 0, and so gives there:

| Quantity | At the point 0 |
|---|---|
| Below and above in `one`, `two`; their ratios | The value of `alone`; 1 for a change that `alone` does not have |
| Neighbour in `one`, `two` | 0 |
| Ratio of the neighbour, and reach of the neighbour term | The value at the last gap that the curve has. It is a point of the curve like the others, so the curve is flat at that gap |
| Reach of the other terms | The value of the pattern without neighbours |

`D`, `b` and any table over spacing read their largest spacing there. `v` and `p'` of section 5 are 0. In `bias` the neighbour has the own mask.

## 3. From drawn to silicon

Without an optional table nothing changes. Take a row of wires with their drawn sides and masks. In each step of `bias` all walls move at once: each outward by the table for its own mask and that of the neighbour on its side. An axis `silicon` reads the width of the wire and the gap there as they are before the step, an axis `drawn` the drawn ones.

| | From |
|---|---|
| `W`, `G(s)` | The wire in a row with its neighbours, each with its own width, and nothing beyond them |
| `N(s)` | The neighbour on side `s`, in a row with this wire only, and as wide as it: what the etch makes different between two wires of one drawn width |
| `b`, `b'(s)` | `bottom_move` at our width and the smaller spacing, and at the width of the neighbour and the spacing of side `s` for its bottom. 0 without a table |
| `D(s)` | `damage.side` at the spacing of side `s`, no less than 0 |
| thickness | Nominal without a density. Else the density, times `W / width` when the polynomial wants the one in silicon, is kept within `density_limits`, gives the change, and the thickness is kept within `limits`. `W` is that of the geometry set, and the width in `ranges`, `density_limits` and `terms` is `W` or the drawn one, as `sizes` says |

The width of a neighbour can be anything, as it is also the length of metal that runs across towards our wire, and the rest of a shape at a corner. Here it is held between the smallest and the largest width of its layer, or ours where that is larger. A limit that the layer does not have holds nothing. A table that is an `error` outside its points is read at the nearest one for this width, but not for a spacing. On an axis `silicon` it is the one of the neighbour itself, as it is before the step; `bottom_move` has drawn sizes only. So a width makes no lack, unless it is not above 0 or not finite. Then it is `size`, for the charge and for `ohm`, since `Wr` is that of a wire in the same row. `D`, `mask_factor` and the thickness go by our width.

Crossing wires: `c` is the mean of the widths of the two masks, each with the other on both sides at the same spacing, and `s` the drawn pitch less `c`.

## 4. Records

For a wire along `y`, in silicon, with what the format says of a layer unless the table says otherwise. `own` is from `-w/2` to `w/2`; `right` from `w/2 + g` to `3w/2 + g`, `left` its mirror image; all endless. The middle of `own` is at 0 across it. Along which of `x` and `y` it runs, the shapes say. A plane is the layer endless both ways; `ground` and nothing have no shape. `B`, `A` are a plane below and above.

| Record | Shapes | Axes | Needed |
|---|---|---|---|
| `alone(B, A)` | `own`, planes `B`, `A` | `w` | Every pair of planes |
| `one(B, A)`, `two(B, A)` | and `right`; and `left` | `w`, `g` | The same |
| `thin`, `wide`: one, two | Neighbours `w / 1.5` and `2 w` wide | `w`, `g` | The two *extreme* pairs: `near`, the first plane on both sides, and `open`, ground and nothing |
| `half`, `full`: alone, one, two | With `D0` and `D1` the least and largest value of the table of `damage`, no less than 0, and `a = min(D0, g/2)`, `b = min(D1, g/2)`: all wires have the damage `(a + b)/2` for `half` and `b` for `full`. Without neighbours `g` is infinite | `w`, `g` | The extreme pairs, when `D1 > D0` |
| `down`: alone, one, two | The bottom of all wires moved by `S`, the value of `bottom_move` that is furthest from 0, the negative one when two are | `w`, `g` | Every pair, with `bottom_move` |
| `beside`: one, two | The bottom of the neighbours only | `w`, `g` | The same |
| `between`: one, two | `times` `f` between facing walls | `w`, `g`, `f` without 1 | Every pair, with `mask_factor` |
| `crossed`: alone, two | `own`; wires of `L` from `-cw/2` to `cw/2` along the wire, endless across, repeated each `cw + cs`, with the bottom that the record has; planes `P`, `O` | `w`, `g`, and one axis with `cw`, `cs` and how deep the bottom is | Every side with a layer |
| `deep`: alone, two | The same with `P3` for `P` | The same | Every side with a second layer |
| `row(k)`: alone, two | `own`; wires of `Q` along `own`, from `shift - q/2` to `shift + q/2`, repeated each `p`; planes `P3`, `O`. `k = 1`: also crossing wires of one size `cx`, `cy`, `cx` wide and `cy` apart, which is a point of `crossed`; a reader does not look at their bottom | `g`, `shift` from 0 to `p/2` in even steps | The same |
| `full`, `stop`, `gone`: alone, two | `own` and neighbours, the planes that both sides have as `O` in the next table, in a box from 0 to `2a`. `stop`: `own` ends at `a`. `gone`: the neighbours end at `a` | `g` | For ends, at widths `w0 < w4`; `gone` at `w0` with neighbours only |
| `full`, `gone` again: alone, two | The same at `w0`, in a box with its own `a`, between `L` on each side that has a next layer and, where there is none, the plane from before; only when these are not the same two planes. `gone` with neighbours only | `g` | For neighbours that end |
| `near(i)`: alone | `own`, narrowest, from 0 to its end; wires of `L`, each where it is, endless across; planes `P`, `O`; in a box from 0 to beyond the end. A wire of `L` near the end is a group of its own, and the others are one | | For ends near crossing wires, for every side with a layer |
| `ahead(kind, beside)` | `own`, narrowest, from 0 to its end, in a box from 0 to beyond it. `kind`, all of `m` and beyond the end: `nothing`; a `pad` in line, as wide and about twice as long; the same `aside`, two widths to the side; `across`, a wire as wide that is endless across; a `wire` in line that goes on. `beside`: nothing; two neighbours that `pass` the end; two that `stop` at it, and with a `wire` ahead go on beyond where that begins. The planes are those of `stop`; `nothing` with nothing and with `pass` can have the shapes of `stop`, and is told from it by its box, which does not end at twice the length of `own` | The distance to the metal ahead | For ends: `nothing` and `pad` with nothing and `pass`, `nothing`, `across` and `wire` with nothing and `stop`, `nothing` also with both, `aside` at one distance with nothing |
| `joined(pin)`, `apart(pin)` | The metal of a net on two layers that ends in one cut of a kind and size, with its pads; wires of others along on both layers, the nearest ones on both sides at one gap; with the cut, and the same without it. `pin`: none; `below` or `above`, where that metal is `own_rest`. A pin goes as far past the cut on both sides along the way that the wires of its layer run, or is endless there; it can be there in two widths across | | For each size of a cut and each `pin`, twice: with others close on both layers, and far on both |

Roles of the planes, for crossing wires on one side:

| Side | `L` | `P` | `O` | `Q` | `P3` |
|---|---|---|---|---|---|
| below | first | second plane | above: second layer, else first, else nothing | second layer | third plane |
| above | first | second plane, or nothing | below: second plane, else the ground | second layer | third plane, or nothing |

A layer with exactly one layer above it has `crossed` and `deep` of the side below twice: with that layer as `O`, and with nothing there. What they are compared with has the same `O`.

A builder moves the bottom of crossing wires to where a drawn wire of this width at this pitch has it, begins their axes at the narrowest and closest wires that the process leaves, and takes about 10 % density for `cx`, `cy`; a reader takes what is there. Every point of `w` and `g` has to be one of `alone`, `one`, `two` with the same planes, where the values for comparison come from. Records are found by their shapes. What a term is, is told by the layer and place of its shapes; the charge on the ground belongs to the last plane below.

## 5. A wire between two planes

For a pair of planes `pair`, each side `s` and `k = 0, 1, 2` neighbours. `two` has the mean of left and right as its neighbour term, and both of them in its total. `read` is the grid of section 2, over all points of its patterns; only `n` and `o` in `place` are read over those widths and gaps that `thin` has, so `x` and `n` can differ also for the pair `near` itself.

```
V(k)       = read(alone, one or two of pair; W, G(s))             below, above, neighbour
V0         = read(alone of pair; W)

ratio(change, kind of term; k) = read(R; W, G(s)), and at each point of the record with the change
             R = 1 where the term without the change is not positive, else
                 B(1, with / without; min(with, without) / (0.02 * total without))

planes     = the two terms below and above. Their sum is one term in E(e) and place
E(e, kind) = P(u; 1/2: ratio(half), 1: ratio(full)) * P(v; -1/2: ratio(thin), 1/2: ratio(wide))     for e = near, open
             P(x; a: y, b: z) = the parabola through (0, 1), (a, y), (b, z)
             u = (D(s) - D0) / (D1 - D0), for k = 1, 2 with each of the three no more than G(s)/2; factor 1 when D1 = D0
             v = clamp(1 - W/N(s), -1/2, 1/2); factor 1 for k = 0 or nothing on the side
place(kind)= planes:    x = below + above of V0                   neighbour: x = neighbour of V(k)
             n, o = the same quantity in near and in open, read from the points w, g of thin only
             q = B(1/2, clamp((x - n) / (o - n), 0, 1); |o - n| / (0.02 * total there in near))
F(kind)    = E(near) + q * (E(open) - E(near)); only one of them when E, n or o of the other has no value: `replaced`

M, M'      = ratio(down of pair), ratio(beside of pair)           each term by itself
H(term)    = step(M; p) * step(M'; p')                            p = b/S, p' = (b'(s) - b)/S
             step(M; p) = 1 for p = 0; below: 1 / (1 + p (1/M - 1)); others: 1 + p (M - 1); not positive: `range`
A(term)    = C over ln f of ratio(between of pair, at f), with 1 at f = 1, read at the factor of the two masks and the drawn spacing
             1 for k = 0, nothing on the side, or the factor 1

T(s, k)    = V(k) * F(planes or neighbour) * H * A                for each term
```

**Both sides**, with `g(a, b) = sign(a) sqrt(a b)` when `a b > 0`, else 0, and `E(s) = T(s,2) - 2 T(s,1) + T(s,0)`:

- below and above: `max(0, T(l,1) + T(r,1) - (T(l,0) + T(r,0))/2 + g(E(l), E(r)))`;
- neighbour on side `s`, when there is one: `max(0, T(s,1) + min(0, g(T(l,2) - T(l,1), T(r,2) - T(r,1))))`.

**Solved places come back.** For a wire whose width, gaps, damage, bottom and factor are those of a point, the answer is what was solved there. So the patterns without neighbours are read for the damage that the wire has, also where a gap would leave no room for it. Three things are not so on purpose: damage and the width of neighbours change `below` and `above` by one factor, so only their sum comes back; a change of a term that is next to nothing counts bit by bit (`B` above); and a second neighbour never gives the first one more.

## 6. Crossing wires and the second layer

**Reach, at load.** For each point of `crossed`, `J = (crossed - bare) / (plate - bare)` for three terms: *behind* (the charge on `P`), *opposite* (on `O`), *neighbour*. `plate` is the wire between `L` and `O`, where the charge on `P` is 0; `bare` the one between `P` and `O`. `J(crossing)` is the charge on the crossing wires over that on `L` in `plate`.
With `x = |plate - bare| / (asked * total of plate)`, `asked` being that of the record with the crossing wires, `J` becomes `B(J(crossing), J; x)`. Reach `r = clamp(J (cw + cs) - cw, 0.001 cs, cs)`.

**Lookup.** At each `w`, `cw`, `cs`: the grid's curve over the gap for each side, where a gap below the first one reads the first, and the mean of both sides. Then `r` is linear in `ln w`. Then `ln r` is `C` over `ln cs`, through all its points. Then `r` is linear in `ln cw`. Beyond the points of each it stays what it is there. Then `f = min(1, (c + r min(1, s/cs1)) / (c + s))` for each term, with the real `c` and `s`, and `cs1` the smallest `cs` of all points. `f2` is this from `crossed`, `f3` from `deep`; without crossing wires both are 0.
Where the side below has two sets of records, `r = (1 - v) r(nothing) + v r(plate)` comes just before `f`, for each term, with `v` the *opposite* part `f` of the crossing wires above, 0 without them. So the side above is worked out first. For this mix a set with the weight 0 is not needed; for `r`, `r0` and the order of the metal below the one with the plate always is.

**Metal by its rectangles.** `metal` of the next layer is turned into the part of a plate that it is, once for each of the four terms, by the steps for rectangles at the end of this section. What the steps need:

| Term | crossing | behind | opposite | neighbour |
|---|---|---|---|---|
| `short` | 0.25 | 0.25 | 0.2 | 0.3 |
| `long` | 0.55 | 0.7 | 0.9 | 0.8 |
| `t` | 0.3 | 0.6 | 1.1 | 0.95 |

`r` is the *crossing* reach `q` (below) of a wire of the smallest `cw` at a gap of `3 h`, over our wire at the smallest `w` with the gaps `G`, from `crossed`; where that has two sets of records, from the one with the plate. The smallest `w` is the first one of these points. `r0` is the same with no neighbours, and so the same for every wire of a layer. `h` is from half the height of `m` to the near face of the layer, and `o` the same for the plane `O`, half the thickness more than the bottom of `m` for the ground below, and infinite for nothing above.

- *Across*, a side moves out by `m = min(gap/3, r (long + (short - long) p))`, with `p = h/(h + l)`. `gap` is the one in front of it in its strip, and `l` how long the metal goes on along the wire, over all strips, at a place halfway from the side to the next side of any rectangle of this layer further in, wherever that one lies along the wire. It goes on over the strips that touch and have metal at this place, the strip of the side being one of them.
- *The order of the metal* is what steps 2 to 4 find with `m` of the *crossing* term and `r0` in place of `r`: which metal is at a place, in which strip, and what is in front of it. It holds for all four terms and for every `r`. Changes in this order are a side that begins, another rectangle that has the metal from here on, at its drawn side, and a side that ends. At one place several count as one change only when their drawn place, kind, `gap/3` and `p` are all the same. For this each of these numbers, and the place itself, is rounded to the nearest 1e-9 (um): what is equal by its definition has to be equal for every reader, however it works it out. Only the comparison is rounded, and no number that an answer is made of. Else they come one after the other, sorted by kind as listed here, then drawn place, `gap/3` and `p`. Between two such changes lies metal too, though the order has no width there.
- In step 5 `x1` and `x2` are two changes that follow each other, each where its side lies with `m` of this term and with `r`: the drawn place, less `m` for a side that begins and more `m` for one that ends. So `x2` can be below `x1`, and then the place counts less than 0. It stays so: the sum over the places is right that way, and it does not matter where metal is parted. Only the sum over all places is then held between 0 and 1, for each term.
- *Places* count by `K(x) = u(x) / (2 u(D))`, with `a = h + t r`, `b = min(o + t r, 4 a)`, `D = a + b`, `u(x) = atan(tanh(pi x / (2 D)) / tan(pi a / (2 D)))`, and `x` kept within `D` on both sides. This is how the charge of a thin wire between two plates is spread over one of them. Here and in section 7 a *piece of metal* is what goes on along the wire at a place without a gap, whatever rectangles it is of, and a *row* is all of them at that place, one after the other. A piece of metal is needed where the place counts for one of the four terms by more than 1e-9 above or below 0, and not the whole rectangle: the same one can be needed at one place and not at another. It is needed also when its places come to 0 in all. What is not needed is not read: it has no lack and no mark `beyond`, and adds nothing. (Sides that act at one place differ by rounding only. That stays below 1e-9, with places up to 1e4 um and planes a few hundredths of a um apart.) Two things are asked before that: a rectangle without a length is `size` wherever it lies; and a side with a list of metal, be it empty, reads `r` and `r0` for the order, so it has the lack of `crossed`, missing or without a result there, also when none of the metal is needed and with `S = 0`. A mean row has no such order, and reads `crossed` only where `f2` is needed.
- *Along*, a piece of length `l` has its width `c` in silicon for each of its two ends, as if it had the gap there on both sides, with the masks at that end; then `s = l + gap - c`. The end moves out by `(c + q - l)/2`, with `q = min(s, r' min(1, s'/cs1))`, `s'` being `s` but no more than the largest `cs`, and `r'` the reach of this term from the lookup above for `c` and `s'`. Metal or a gap smaller than the layer allows is a part of one. With `l1` the larger of `l` and the smallest width, and `g1` the larger of `gap` and the smallest spacing, it is `c = l + c(l1, g1) - l1`, no less than 0, with `c(l1, g1)` the width in silicon of metal of these two sizes. `s = l + gap - c` has the real `gap`, so two ends never act over more than what is between them. The lookup reads its first point for a `c` or `s'` below that. With `s` at 0 or below, `q = s`.

Then `f2` is this with `q` from `crossed`, and `f3` from `deep`. Of the coupling to `L` each rectangle has what it has of `f(crossing)` before the limit of 1, over the sum of all: what is drawn of it, and, when an end of a piece is its own, what that end moves out by. That is no less than 0 for each, with `f2` and `f3` put together, before they are summed. Where several lie at one place it is the first in the list.

*A row that is even* gives here what `width` and `spacing` give, to the last digit. So the mean holds for metal that crosses the whole wire and far beyond, all of one size and one gap, and goes on past both ends of the piece. For anything else it is a stand-in, for a caller that has no rectangles.

**Weights.** Each plane of a side has a part: the first `f`, the second its share `S` of what that leaves, the third its share `S3` of what those two leave, and the last one, ground or nothing, all that is left. So with three layers the weights of the first two kinds of sum below are `f`, `(1-f) S`, `(1-f)(1-S) S3`, `(1-f)(1-S)(1-S3)`; a layer that is not there has no factor. `f = (1 - S) f3 + S f2`, and `f2` with one layer on the side; for the weights `f2` is not needed for `S = 0`, and `f3` not for `S = 1`.
Three kinds of sum take their own `f`. The *neighbour* term has `f(neighbour)` in all weights, and the coupling to planes of the *other* side `f(opposite)`. The coupling to planes of *this* side has `f(crossing)` in the first weight and `f(behind)` in the others. And there, for this side only, the second plane leaves `(1 - S)^m` to those behind it, in place of `1 - S`. So with `f = f(behind)` the weights are `f(crossing)`, `(1-f) S`, `(1-f)(1-S)^m S3`, `(1-f)(1-S)^m (1-S3)`: the second plane itself has `S` without a power. `m` is from below for rectangles, and 1 for a number.
These weights need not add up to 1. `S` is from the charge that was measured on a row, and `m` from what was measured behind it; a wire has less charge on a plate that is far than on one that is near.
With `C(i, j)` from section 5 for plane `i` below and `j` above, for each um: neighbours: the sum of `low(i) high(j) C(i, j)`; to plane `i` below: `low(i)` times the sum over `j` of `high(j) C(i, j)`; above in the same way. For each of the three kinds of sum, a weight is such a product. A pair whose weights are all 0 is not needed. One without a value whose weights are all at most 0.01 is left out. Each of the three kinds of sum is then divided by 1 less the weight that the pair has in that kind, for all its planes, or both neighbours, alike; with more, `per_um` is `none`.

**Share of the second layer.** At load, for each `row(k)` and each gap in it, the lone wire too, three numbers. `a` is the charge on the wires of `Q` over the charge on `Q` as a plane, and `h` is from half the height of `m` to the near face of `Q`. That plane is in `alone` and `two` with the planes `Q`, `O` for `k = 0`, and behind the wires in `crossed` at `cx`, `cy` for `k = 1`. A mean is over `shift`, by the trapezoidal rule; when one of the points that these numbers need has no result, all of them are `unsolved` for this side of the layer, at every gap. They need the points of both `k`, also when nothing crosses the wire that is asked for. That holds for rectangles on `Q` only; a number for `S` needs none of them.

| | |
|---|---|
| reach `r` | (mean of `a`) `p`, less the smallest drawn width of `Q` |
| spread `t` | From 0.5 to 3, so that a row has the solved `a` at `shift` 0: the sum over its wires, the middle of each at `x = i p` and all `B` = (mean of `a`) `p` wide, of `k((x + B/2)/(h t)) - k((x - B/2)/(h t))`, with `k` from the steps below, as far as it is not 0. Found by halving the range 60 times: the upper half when the sum is above `a` |
| power `m` | `ln(e) / ln(1 - mean of a)`, where `e` is the mean of the charge behind the row, on `P3` or the ground, over the same without the row: `alone` and `two` with the planes `P3`, `O` for `k = 0`, and `deep` for `k = 1`. 1 when `e` is not between 0 and 1, or the mean of `a` not below 1 |

`r` has to be positive and at most `3.1 h t`, else the layer is `range`. As `t` is at most 3, `r` above `9.3 h` is that before `t` is looked for, and no charge of a file says over how many wires the sum goes. Each number is `C` over `1/gap`, the lone wire at 0, read at the gap of each side, no less than the first one, and the mean taken. With `f` the *behind* part of `f3` for the crossing wires here and `f1` the same for `cx`, `cy`, it is then `x(0) + (x(1) - x(0)) f/f1`, where `r` and `m` are no less than 0 and `t` is kept in its range. Only rectangles need these numbers; without them they are a lack, and a number for `S` has an answer.

**Steps for rectangles.** All metal of a layer, of any net, is given as rectangles: `across` the wire, from its middle, and `along` it, from the start of the piece. For a part of a plate only their union counts, not how it is cut.

*What has to be given.* Metal is given whole. A rectangle on a next layer that comes near enough to a piece or to an end to count is given with its full length, and so is each one that goes on from it along the wire, where the two touch over more than a corner. How far a side moves depends on the whole length of its metal, by `h/(h + l)`, so metal that is cut where a tool stops looking gives another answer. Other metal that lies further from an end than `20 c0` can be left out. For a piece the gap in front of metal counts as far as the largest `cs`, and further where a table of the process for the layer goes on further, or has other values for the masks in front.

1. Cut along the wire at each side of a rectangle. In each *strip* across, between two of these cuts, the metal is a set of intervals, those that touch being one.
2. Each interval moves each of its sides out, by the gap to the next one in the same strip.
3. Cut across the wire at each side before and after the move. At each place the strips that cover it make the pieces of metal of its row, those that touch being one.
4. Each of them moves each of its ends out, by the gap to the next one at the same place. An end that is not over the piece of our wire, or that could not come onto it by half of its gap, stays where it is, and nothing is read for it. Then only what lies on the piece counts.
5. The part of a plate is the sum over the places from `x1` to `x2` of `(K(x2) - K(x1))` times the covered part of the length; this sum is at most 1. So metal over all of it is a plate. The covered part at a place is the sum over its pieces, each from one moved end to the other, as far as it lies on the piece of our wire.

For the second layer both moves are `r tanh(gap/r) / (2 tanh(3))`, and `r/2` from a gap of `3 r` on. There `K(x) = k(x/(h t))`, with `k(y) = u(y) / (2 u(3.1))`, `u(y) = atan(tanh(pi y / 4))`, and `y` kept within 3.1 on both sides. Two sides with a small gap between them go past each other by a little: a strip covers a place when at least one of its moved intervals does, and in step 5 each piece counts by itself.

**Share of the third layer.** Seen from a distance, wires of the drawn width `w` and the pitch `p`, width and spacing together, are a plate that is `d = (p/pi) ln(1 / sin(pi w / (2 p)))` further away. With `h3` from half the height of `m` to the near face of the layer, `S3 = h3 / (h3 + d)` below, and the root of that above, where nothing is behind it.

## 7. Ends, cuts, capacitors

**Line ends.** `longer` of a stop is the table of `line_ends` at the width of the stop, the gap, and the width ahead or the `run`. With metal ahead whose gap is at most the last one (1e-9 um more does not count) of the table in `cut_apart` for the two masks, it is that table instead; a plain number there has no last gap and does not count. A pair of masks without a table is `absent`, in `cut_apart` also when `by_masks` has one. With nothing ahead it reads the largest gap and width of `by_masks`, and the own mask. It is 0 without `line_ends`, and always when `run` over the width of the stop is below `least_ratio`, also where `cut_apart` would be read. The length for `ohm` stays.

**Ends.** `e = stop - full/2` for each of three terms: a neighbour, all below with the ground, all above; at the widths `w0` and `w4`, for the lone wire and each gap. Each is `C` over `1/gap`, the lone wire at 0, where a neighbour has 0; a gap below the smallest one reads that. Between the two widths, and beyond them, `e` is a line in the width in silicon of a lone wire as wide as the stop. So an end between two neighbours at the same gap `g`, with plates on the second layers and nothing on the next ones, has `n(g)` to each of them, `b(g)` below and `a(g)` above. `E0` is that of the lone wire at `w0`.

*An end sees what the piece sees.* The piece has other neighbours and other metal around it than the pattern has, and the end has them too:

1. *The metal around shields the neighbours.* `v(s)` is what the piece has to the neighbour on side `s`, over what it has there by section 5 between the planes of these patterns, and at most 1; 1 when that is not above 0. With a neighbour this pair of planes is needed, whatever its weight in the piece. Each side has `n(s) = v n(g)`, `b(s) = b(lone) + v (b(g) - b(lone))`, and `a(s)` in the same way; without a neighbour 0, `b(lone)`, `a(lone)`.
2. *The two sides can differ.* `E(below) = sqrt(b(left) b(right))`, and the plain mean when one of them is not above 0; `E(above)` in the same way. The neighbours get what `E(below)` and `E(above)` leave of the mean over both sides of `2 n + b + a`, as `n(left)` to `n(right)`, and 0 when both are 0.
3. *Neighbours can stop, and metal can be ahead* (below). They change these four numbers, and all that follows uses the changed ones.
4. *Metal on one side takes from the metal on the other side too*, not only from the planes there: last step for metal on the next layers.

*Near `metal`.* `c(s) = (cw + q)/2` for one of the narrowest wires of the patterns, `cw` wide, with `q` of the *crossing* term over the lone wire `w0` with planes `P` and `O`; `c0 = c(nothing beside)`. At load, for each `near(i)`: the charge to each group, and to the planes below and above, less what section 6 gives for this wire as a piece without an end, and for the two planes less `E0` too. For this the metal is the wires of `L` as the record has them: in silicon already, so without `bias` and without a smallest size, and without images in the walls of the box. The piece is from 0 to the end. So each wire with a charge of its own within `4.5 c0` of the end is a point: its place `x = p/c(s)`, where `p` is its middle past the end as it is drawn, below 0 before the end, and `s` the smaller gap beside it, the largest `cs` at most; and four numbers `u`: for itself, below, above, and the sum over all groups.

Between the points of one spacing `s` each number is a chain of lines `u(x)`, where this `s` counts in the limits too: from 0 at `x1 - 4 c0/c(s)` to the first point `x1`, on through all points before `3 c0/c(s)`, and to 0 there. It is 0 outside. Where several points of one spacing have the same `x`, exactly and without a tolerance, the line before it goes to the first of them in the order of the file, and the one after it starts from the last, which also counts at `x` itself. Two that are only nearly the same have a steep line between them. `U(x)` is its integral up to `x`.

At a stop, take the metal as it is after step 3 for the *crossing* term: at each place across a row of pieces along the wire. An end sees each row up to `20 c0` from it, before and past it: what lies further away does not count, metal that only comes up to there lies outside (on the grid of 1e-9 um of section 6), and a side that is cut has nothing in front of it, and neither has one whose next piece lies wholly outside. Where the sides lie across the wire stays as for our piece. Each piece is then all that the end sees of it, also what lies before or past our piece: its middle, its sides and `W` are of that, and not of what is cut off. Which metal is needed goes here by the *crossing* term alone, and each piece of metal that is needed and that the end sees is read, also where nothing is added. A side with a list of metal, be it empty or not needed, counts as one with `metal`: without `near` patterns it has their lack. Take each piece for the gap on each side of it, with `W` its width in silicon and `s` as above, `s` then held to the spacings of the points, for `c(s)`, for `q(W)` and for the line in `ln s`:

1. `p` is its middle past the drawn end, and `c(s)` is with the `s` of this piece, for both spacings of the points. In the points of the two spacings around `s`, take the mean of each of the four `u` from `x0 = (p - (W - cw)/2)/c(s)` to `x1 = (p + (W - cw)/2)/c(s)`, which is `(U(x1) - U(x0))/(x1 - x0)`; for a piece not wider than `cw`, where up to 1e-6 um more does not count, it is `u(p/c(s))`. Between the two a line in `ln s`.
2. Only its own number, not the other three, times `(W + q(W))/2` over `c(s)`, `q(W)` being `q` for a wire `W` wide.
3. For all four, the mean over both gaps, times what the place counts for the *crossing* term, `K(x2) - K(x1)`, which can be below 0 here too, times `E/E0` of this side, no less than 0.

The end adds to each piece its own number, and the sum over all places is that of the rectangle. A piece that several rectangles make is shared: each has the part of the integral between its own two ends, as they lie between those of the piece; for a piece not wider than `cw`, in the same sense, it goes by length. At each place `E(below)` and `E(above)` change by the two numbers of the piece with its middle nearest to the end, of two that are as near, to 1e-9 um, the one with the smaller place along the piece, at its start too, and that of its side also by its sum less the own numbers of all pieces there.

What metal on one side takes from the other side (the number below for metal above, and the other way round) it takes in proportion from all that this side has: where there is `metal` too, with `T` all that the end has on this side without it, its own numbers and the rest (the changes by its own metal are in, and what metal ahead takes is not), the own numbers of that side count `max(0, 1 + taken/T)` times, 1 time when `T` is not above 0, and the rest of `taken` goes to the planes.

*The planes.* Without `metal`, `f(crossing)` of `E` of a side goes to the first plane. With it, the sum of the own numbers goes there. The rest goes to those behind with the shares `S`, `(1-S) S3` and what is left, without the power `m`. What would go to nothing above is added to the rest below once the first plane there has its part, so it goes to the planes behind that one.

*Neighbours that stop.* From `ahead(nothing, pass)` and `ahead(nothing, stop)`, with `l` what both neighbours have more in the first one, at their gap `g`: a neighbour that stops keeps `1 - l/(2 n(g))` of its `E`, with `n(g)` for the width of `own` there. What it loses goes to below and above, each the part of `l` that it has more in the second one.

*Metal ahead.* At load, for each `kind` and `beside`, over the distance `d`: `A`, the charge to the metal ahead (for a `wire` between neighbours the one in line only; the two beside it are in the total), and `G`, the total less that with `nothing` ahead and the same neighbours. Both are at least 0.0001 fF. The logarithm is a line in `sqrt(d)` between the distances; before the first one it stays; after the last one, `d1`, the value falls as a line in `sqrt(d)` to 0 at `2 d1`. Which metal counts at all goes by the `d1` of `across` without neighbours. `pad`, `wire` and `across`, with and without neighbours, have one `d1` (to 1e-6 um); where they have not, metal ahead and neighbours that stop are `absent` for the layer, because one charge is taken over another, which must not end before it. Written without `beside` it is the one without neighbours. At the first distance also `q(kind, beside)`, the part that the neighbours beside `own` have in what they and the planes lose against `nothing`, and `p`, the part of `below` in what the planes lose, each within 0 and 1, and 0 when the sum that is lost is 0 or less.

A pad takes a part of the front of the end, and a wire across takes all of it. A place `x` to the side counts by `H(x) = atan(x/s)/pi`, with `s^2 = d^2 + s0^2`, and metal acts to the side by `z = s tan(pi/2 Q) - w/2`, no less than 0, with `Q = A(pad)/A(across)`, at most 0.999, and `w` the width of `own`. So a pad in line takes `Q`. `s0` is from `aside`: `s` from `w/10` to `30 w`, found by halving 80 times, so that with `Q` at the first distance the pad there takes `A(aside)/A(across)`, more with a larger `s`; then `s0^2 = s^2 - d^2`, no less than 0.

Each rectangle ahead, in silicon, from the end at its `longer`: metal more than `8 w` wide is a wire across, whose width is its length along ours, with the gap from our end at its `longer` on both sides, with its own mask, and ours on both sides of it; its near side is at `d`, and `d` is 0 for metal that touches the end or covers it. Other metal has its own width in silicon, with nothing beside it, and its near end where it is drawn. Sizes below the smallest count as in section 6. Its length `t` goes on over all rectangles that touch or cover what came before, at the middle of this one. Those with `d` below `2 d1` count, nearest first, then from left to right (`d` and the sides to 1e-9 um):

1. It takes the front from `u0 - z` to `u1 + z`, its two sides; where other metal that counts lies wholly to one side of it, whatever its distance ahead, no further than half way to that, between the sides in silicon; and only what nearer ones left. Each of those has taken all of its own front, with its `z` and up to half way, and not only what it covers. `P` is the sum of `H` over this. For an end `W` wide, `H` is its mean over `x - (W-w)/2` to `x + (W-w)/2`.
2. Alone, with `k = 1 - t0/t` for metal that is not across and longer than the pad, `t0`, else 0: `A = A(across) P (1 + k (A(wire)/A(pad) - 1))`, times `(b(lone) + a(lone))` of this width over that for `w`.
3. The total grows by `A` times `j + (G(across)/A(across) - j) y`, with `j = G(pad)/A(pad) + k (G(wire)/A(wire) - G(pad)/A(pad))` and `y = (P - Q)/(1 - Q)`, within 0 and 1.
4. *What the neighbours leave.* For each side with a neighbour the case is `across, stop` for a wire across, else `wire, stop` for one that stops and `pad, pass` for one that goes on. `h(A)` is `A` of the case over that without neighbours, at most 1, to the power `m/2`, with `m = min(1, g/gap)` and `g` the gap of the patterns; `h(G)` the same for `G`. The neighbours leave the product of `h(A)` of the charge, and of the growth over the charge the product of `h(G)/h(A)`.
5. *What the metal around leaves.* Metal ahead is to the end what a neighbour is to the piece. A wire `w0` wide has `n(s)` to one neighbour at the gap `s` and the total `T(s)`, by `V(1)` of section 5 alone, and by the weights of section 6 as they are for the piece, a pair of planes without a value being left out as there; `N(s)` and `Z(s)` are the same between the planes of these patterns. `s` is that of `H`, no less than `g`. It leaves `n/N` of the charge, and of the growth over the charge `(T(s) - T(lone))/n` over `(Z(s) - Z(lone))/N`, each within 0 and 1.
6. `A`, and the growth over it, count the smaller one of what 4 and 5 leave: the stronger of two shields counts, not both. The product of the two is `G`.
7. The rectangle has `A`. Each side of the end loses half of `A - G`: the neighbour there `m q` of it, by its case, and below and above the rest, `p` of it and what is left. A side without a neighbour loses all of its half below and above, with the `p` of `across` for a wire across and of `pad` for any other metal. The neighbours lose it from their `E`. A side, below or above, loses it at the end, from all that the end has there (the numbers of the rectangles, and the rest before it goes to the planes), in proportion: with `T` the sum of these and `L` what is lost, the rectangles count `max(0, 1 - L/T)` times, 1 time when `T` is not above 0, and the rest is what then makes `T - L`.

**A neighbour that ends.** It acts past its end by `R`, and a caller moves the end out by this before it cuts a net into pieces, from where it is in silicon: the drawn end and its `longer`. What is asked is how long `R` is, for our wire with both gaps as they are at that end and the metal on the next layers.

1. For each of the two sets of `gone`, and each of its gaps where `full` is above `lone` by more than 1e-4 of `full`, it is `a (2 (gone - lone)/(full - lone) - 1)`, no less than `-a` and no more than `a`, the length of the neighbour in the pattern: totals of the same set at `w0`, `lone` being `full` without neighbours. The 1e-4 are there for rounding and not for the error of a solve, which is larger: the smallest difference in the six open kits is 5e-4 of `full`, and none of their gaps may go. Against the error of a solve the bound of `a` holds. Between the gaps of a set a line in `1/gap`, at the gap of this neighbour in silicon; below the first gap the value there, above the last one the value there. `far` is from the first set and `near` from the one between `L`; where there is no such set because its planes would be the same, they are equal. A set that should be there and is not, or has no gap left, is `absent`, and a point without a result `unsolved`; this takes away `R` only.
2. `f` is the mean of `f2(crossing)` over the sides that have a next layer, above first, as in section 6, for our wire with both neighbours going on. Metal by its rectangles counts on the stretch from `2 c0` before the end to `2 c0` past it, with `c0` of that side from above, as far as our wire goes: so the piece is this stretch. Only *crossing* tells which of it is needed. Above *opposite* does too, but only when both are so: the side below has crossing wires or a list of metal, and it has the two sets of records that *opposite* mixes. Where nothing of our wire is in it, `f2` is 0 for all terms; the sizes of the metal and the patterns `crossed` and `near` are asked for all the same. A number for the crossing wires is taken as it is. A side with rectangles on it and no `near` patterns has no `c0`, and so `R` has its lack.
3. `R = far + f (near - far)`.
4. Other metal of the layer in line with the neighbour, of any net, acts from its side. With `h` half of the distance to it, from one end in silicon to the other, `R` becomes `(R^-1.7 + h^-1.7)^(-1/1.7)`, and the smaller one of the two when either is not above 0. In line is metal that lies over more than a corner of the range that the neighbour has across our wire, the next one along it.

**Cut.** What it adds is the total of `joined` less that of `apart`, once for two pads, whatever the number of cuts. That is less than what is on the cut, because it takes from the metal that it joins. The question has the drawn size. With a `bias` for the via kind, `shorter` and `longer` at the drawn size are added twice each to the two sides, and the patterns are those whose cut has this size, also with `x` and `y` exchanged. Two with the same `pin`, gaps and length, but other metal around, count as one: the first.

The patterns of a cut with one `pin` are *close* ones and *far* ones: a pattern is close when the sum of its two gaps is below the middle between the smallest and the largest sum. Without both it is `absent`. The far one of two that belong together has its neighbours further away on both layers, by more than 1e-6 um: else there is nothing to read between them. Where the largest sum over the patterns of one kind and size of cut with one `pin` is less than 1.5 times the smallest, all of these are meant for one distance, and such a pair is `absent`; otherwise a reader refuses the file (`RCM0109`) and names the two. Steps 1 to 3 give for two patterns that belong together, a close one and a far one, the part `t` of the close one and `1 - t` of the far one.

1. *Others beside it.* `gaps` has for the metal below and above two drawn gaps to the nearest metal of other nets on that layer, left and right of the way that its wires run, each from the widest place of our metal at the cut; `null` where there is none. Metal of our own net does not count. For each layer, with `s` its smallest drawn spacing, and `g1` and `g2` the gaps in the two patterns, in silicon and from the widest place to the nearest one, as a wire of others can have steps there, `G = s + g2 - g1` is what the second one is as drawn. Each gap `g` has `t = (1/g - 1/G)/(1/s - 1/G)`, within 0 and 1, and 0 for none. With `t` the mean of all four the cut adds `t close + (1 - t) far`.
2. *On a pin.* `pin` has its `side`, the part of the drawn cut that it `covers`, its `width` through the middle of the cut, across the way that the wires of its layer run, drawn, its part of the `frame`, and how far it goes `past` the cut, drawn, to both sides along the way that the wires of its layer run.

   *Which patterns belong together.* A pin that is drawn with one width can have another one in silicon between far neighbours than between close ones, and another one where it goes on than where it ends. So the patterns are divided in this order, and a size in silicon is never compared across a gap or a length:
   - by the gap, into close and far ones, as above;
   - each of these by the length, which is how far the pin goes past the cut, at most two of the shorter side of the cut in silicon: below the middle between the least and the largest length it *ends*, else it *goes on*. Lengths that all agree to 1e-6 um are one, and the pin ends;
   - each of these by the width in silicon: the narrowest and the widest. Widths that all agree to 1e-6 um are one, and the pin is a narrow one.

   Close and far with not the same lengths or not the same number of widths, two widths at one of two lengths only, and two widths with one length are `absent`. So there are up to four pairs of a close and a far pattern, and each pair has its own `t` of steps 1 and 3.

   What follows is done for the close patterns with `t` times their value, and for the far ones with `1 - t` times theirs, each with the sizes `l1`, `l2` and the widths of its own patterns. The sum of the two is the value on the pin. Step 1 gives one value from the patterns where it ends, `l1` past the cut, and one where it goes on, `l2` past it, but no more than two of the shorter side of the cut; `l1`, `l2` and this side are those of the patterns, in silicon. Where the pin of a pattern goes past the cut by two lengths, the smaller one is that of the pattern. Each side has `ln(l/l1)/ln(l2/l1)`, within 0 and 1, and the mean of both is the part that the second value has. With patterns for one length only, which a builder takes from a wire that ends, their value counts for every length, with the mark `replaced` at the side of the pin. All this is done for the narrow pin and for the wide one. Their widths `w1` and `w2` in the line that follows are in silicon too, and lie between the width where the pin ends and the one where it goes on by the same part as the value does. With `b` the width that it counts as, the second one has the part `(1/w1 - 1/b)/(1/w1 - 1/w2)`, within 0 and 1, and the first one alone when there is one width.

   A pin counts as wide as a straight one that covers as much around the cut, because at a corner or at the end of a bar it covers less than it is wide. `frame`, from 0 to 1, is the part that it covers of a frame which reaches half of the size of the cut beyond it on all four sides, without the cut. With `c` the shorter side of the cut, as drawn, `v = c (1 + 3 frame)/2`, held between `c` and `2c`, and no more than `width`. For a `width` of at most `2c` the pin counts as `v` wide, else `1/(1/v + frame (1/width - 1/(2c)))`.
3. *Metal ahead.* `ahead` has for the metal below and above two drawn gaps, one to each side along the way that its wires run, straight ahead of the cut; `null` where our metal goes on, by more than two of the shorter side of the drawn cut past it, or nothing is there. What counts lies in a band as wide across the wires as the drawn cut, over the cut itself, also where the cut is not in the middle of its pin. Our end is where the line along the wires through the middle of the cut leaves our metal of this layer, pins included and pieces that touch taken as one, also when that is inside the cut or our metal reaches further beside that line. The gap goes from there to the near side of the nearest metal of others, obstructions too, that begins at this end or beyond it and covers any part of the band; to touch its edge is not enough. It counts in full however little of the band is covered. Each has the `t` of step 1 for its layer, and `e` is the sum of all, each times 0.25. In the patterns with this pin it is 0.18 for the metal that is the pin; in those without a pin it is 0.25 there too, because there that metal is a pad and its end weighs as much as any other. In step 1, for patterns with and without a pin, `t + e (1 - t)` with the `e` for these patterns stands for the mean `t`.
4. `covers`, held within 0 and 1, is the part that this has, and the rest is the value without a pin. What has no part is not needed.

No pattern of the size and `pin`, or only one gap, is `absent`; one without a result `unsolved`.
The walls are this one number, and nothing says to whom it goes. A caller gives half of it to each of the two nodes that the cut joins, and there to the metal around in the parts in which the wires and pads of that node have theirs, the ground included; a node with nothing else gives it to the ground.

**Capacitor**: `per_area` times the area of the overlap, and `per_edge` times its whole edge. It counts in place of any capacitance between the two plates.

## 8. Resistance

`Wr` is the width of section 3 with the `bias` of the resistance set. `ohm = length * rho / (Wr * thickness) * F`, with `rho` the `resistivity`, or `square` times the nominal thickness. A layer that stands for another one has its own resistance, or none, which is `absent`. A table over width and thickness is read at these two; one over drawn width and spacing at both spacings, and the mean taken. Metal closer than the rules allow does not take the resistance away: here a spacing below the smallest of the layer counts as that one, with the mark `beyond`. `F = 1 + dT (a + b dT)` at `Wr`.

A via: the `ohm` of its size, or `per_area` over its drawn area, times `F` at that area. When the file has the size only with `x` and `y` exchanged, `cover_x` and `cover_y` are exchanged too.

## 9. Check

`made-up.json` has charges from short formulas: patterns for two of five routing layers, a variant of one and a plate, three corners, three patterns for `check`, a layer that stands for another, and points without a result. `made-up-questions.json` has 262 questions on it, and `made-up-answers.json` the answers. The values on the way, what is found at load, and the report in it are a help in a form of their own, and no part of an answer. Codes, words and places are part of an answer, and free text is not.

## 10. One question with its numbers

On the file of section 9: `m3`, length 1, width 0.25 of mask 1; 0.14 to mask 2 on the left, 0.3 to mask 1 on the right; crossed by `m2` below (0.15 wide, 0.5 apart) and `m4` above (0.3 wide, 0.2 apart, masks 1 and 2); the second layer is half a plate below and a whole one above.

| Sizes | Left | Right |
|---|---|---|
| `G` | 0.138333 | 0.277667 |
| `N` | 0.265333 | 0.275667 |
| `D` | 0.00633333 | 0.0116667 |
| `u`, `v` | 0.316667, 0.0125628 | 0.583333, 0.0495768 |
| `p'` | 0 | -0.266667 |

`W = 0.262`, `b = -0.0273333`, `p = 0.683333`. Between `m2` and `m4`, for each `k`, in the order below, above, neighbour; `F` is for the planes and the neighbour, and "bottom" has both factors of it:

| Side, `k` | `V` | `F` | Bottom |
|---|---|---|---|
| left, 0 | 0.0617867, 0.0620426, 0 | 1.00626, 1 | 1.16786, 1.0228, 1 |
| left, 1 | 0.0544133, 0.0546387, 0.040132 | 1.00562, 1.02226 | 1.16786, 1.0228, 1.07818 |
| left, 2 | 0.0470399, 0.0472348, 0.0377906 | 1.00562, 1.02226 | 1.16786, 1.0228, 1.07818 |
| right, 0 | 0.0617867, 0.0620426, 0 | 1.01386, 1 | 1.16786, 1.0228, 1 |
| right, 1 | 0.0566222, 0.0568567, 0.0128224 | 1.01129, 1.04638 | 1.17422, 1.02552, 1.0593 |
| right, 2 | 0.0514576, 0.0516708, 0.012274 | 1.01129, 1.04612 | 1.17751, 1.02825, 1.06159 |

Both sides together: left 0.0430073, right 0.0129872, below 0.0582582, above 0.0511432.

| Crossing wires | Below | Above |
|---|---|---|
| `c`, `s` | 0.15, 0.5 | 0.32, 0.18 |
| `r`, crossing | 0.145975, deep 0.131377 | 0.10736 |
| `r`, behind | 0.160572, deep 0.144515 | 0.118096 |
| `r`, opposite | 0.182533, deep 0.164215 | 0.132957 |
| `r`, neighbour | 0.207625, deep 0.186748 | 0.147672 |
| `f`, crossing | 0.444117 | 0.85472 |
| `f`, behind | 0.465452 | 0.876191 |
| `f`, opposite | 0.497499 | 0.905915 |
| `f`, neighbour | 0.534133 | 0.935344 |

| Planes | Left | Right | Below | Above |
|---|---|---|---|---|
| m2 and m4 | 0.0430073 | 0.0129872 | 0.0582582 | 0.0511432 |
| m2 and m5 | 0.0512527 | 0.0174956 | 0.0603697 | 0.0390737 |
| m1 and m4 | 0.0512527 | 0.0174956 | 0.0444467 | 0.0530076 |
| m1 and m5 | 0.0610888 | 0.0235178 | 0.0460597 | 0.0404965 |
| ground and m4 | 0.055083 | 0.0200041 | 0.0394205 | 0.053929 |
| ground and m5 | 0.0656464 | 0.0269159 | 0.0408517 | 0.0412051 |

The answer, for each um: left 0.0483328, right 0.0160223, below: `m2` 0.0259617, `m1` 0.01192, `ground` 0.0105721, above: `m4` 0.0447117, `m5` 0.00494823.

**Nothing on one side.** Width 0.2 of mask 1, 0.2 to mask 2 on the left, between `m1` and `m5`:

| Side, `k` | `V` | `F` | `H` | `T` |
|---|---|---|---|---|
| left, 0 | 0.04698, 0.0471597, 0 | 1.00764, 1 | 1.16145, 1.02064, 1 | 0.0549819, 0.0485012, 0 |
| left, 1 | 0.0422447, 0.0424063, 0.0362513 | 1.00764, 1.02812 | 1.16145, 1.02064, 1.07455 | 0.0494401, 0.0436126, 0.0400494 |
| left, 2 | 0.0375094, 0.0376529, 0.0344255 | 1.00764, 1.02812 | 1.16145, 1.02064, 1.07455 | 0.0438983, 0.0387239, 0.0380323 |
| right, 0 | 0.04698, 0.0471597, 0 | 1.01911, 1 | 1.16145, 1.02064, 1 | 0.0556076, 0.0490531, 0 |
| right, 1 | 0.04698, 0.0471597, 0 | 1.01911, 1 | 1.16145, 1.02064, 1 | 0.0556076, 0.0490531, 0 |
| right, 2 | 0.04698, 0.0471597, 0 | 1.01911, 1 | 1.16145, 1.02064, 1 | 0.0556076, 0.0490531, 0 |

`W = 0.215`, `G(left) = 0.196667`; on the right `T` is the same for all `k`. The answer: left 0.0400494, `m1` 0.0497529, `m5` 0.0438885.

**Rectangles.** An L, `across` [-1, 0.5] `along` [2, 3] and [0.2, 0.5] along [3, 5], with the steps of the second layer, `h = 1`, `r = 0.6`, `t = 1`, and a piece 10 long. Step 2: [-1.3, 0.8] along [2, 3], and [-0.1, 0.8] along [3, 5]. Step 4: 1.7 to 3.3 from -1.3 to -0.1, and 1.7 to 5.3 from there to 0.8. The share is 0.195175300. Cut the other way it is the same.

**Metal by its rectangles.** `m3`, 0.1 wide, alone, 1 um long, over two rectangles of `m2`, `across` [-9, 0.02] `along` [0.35, 0.45], and [-0.1, 0.1] along [0.45, 0.7]. `h = 0.5`, `o = 1.1`, `r = r0 = 0.177411`, since the wire is alone.
For the *crossing* term the places with metal, each with what it counts, and its piece along the wire:

| Counts | Piece | Moves out by |
|---|---|---|
| 0.370323 | 0.35 to 0.45 | 0.0951151 |
| 0.198519 | 0.35 to 0.7 | 0.112306 |
| 0.057771 | 0.45 to 0.7 | 0.107689 |

`f` is 0.248436, 0.25927, 0.27057, 0.292128 for the four terms. `m2` gets 0.014131 for each um, 0.00851067 of it the first rectangle and 0.00562029 the second one.

**The length of a stop.** 0.2 wide for 5 um, 0.3 ahead of a wire 0.2 wide: 25 times as long as wide, which is above 2. The table between its widths, gaps and facing widths gives `longer` = 0.00844444.

**An end near a crossing wire.** 0.1 wide, alone, 3 um long with a stop at its end; on `m2` one wire along [2.65, 2.75], plates on `m1` and `m5`. In silicon the wire is 0.1 wide. `c0 = 0.144494`, and with nothing beside it `x = -2.07621`. The points of the lone wire there:

| `x` | Itself | Below | Above | All groups |
|---|---|---|---|---|
| -3.11431 | 0.0260877 | 0.0124861 | 0.0411513 | 0.0260877 |
| -1.86859 | 0.0282928 | 0.0113025 | 0.0405302 | 0.0282928 |
| 3.11431 | 0.00284002 | 0.0270885 | 0.0470981 | 0.00284002 |

`E0` is 0.00159953 below and 0.00160047 above, `E` 0.00201578 and 0.00202422. The end adds 0.0351923 to the wire, 0.0165082 to `m1` and 0.0532321 to `m5`, in fF.

**Metal on the second layer.** `m3`, 0.2 wide of mask 1, 0.2 to mask 2 on both sides, nothing on `m2` and `m4`, one wire of `m1` right below, `across` [-0.05, 0.05], and `m5` a plate. Nothing crosses, so only `row(0)` counts, and `f3 = 0`. At the gap 0.196667: `h = 1.1`, `r = 1.04312`, `t = 0.615448`, `m = 1.37308`. Each side of the wire moves out by `r/2`, and `S = 0.676195`.
Below, the weights are 0, `S`, `(1-S)^m = 0.212609` for the charge on `m2`, `m1` and `ground`, and 0, `S`, `1-S = 0.323805` for the neighbours and for `m5`.

| Planes | Left | Right | Below | Above |
|---|---|---|---|---|
| m1 and m5 | 0.0382638 | 0.0382638 | 0.0433224 | 0.0382 |
| ground and m5 | 0.0421252 | 0.0421252 | 0.0393332 | 0.0388624 |

So `m1` has `0.676195 * 0.0433224`, and the ground `0.212609 * 0.0393332`. The answer: left 0.0395141, right 0.0395141, `m2` 0, `m1` 0.0292944, `ground` 0.00836258, `m4` 0, `m5` 0.0384145.

**Two sets of records, and the third layer.** `m4` has one layer above it, `m5`. It is 0.5 wide of mask 1, 0.2 to mask 2 on both sides, crossed by `m3` below (0.1 wide, 0.9 apart, masks 1 and 2) and by `m5` above (0.3 wide, 0.6 apart); nothing on `m2`, and on `m1` wires 0.1 wide and 0.9 apart.
Above, `f(opposite) = 0.569367`, which is `v`. In silicon the wires of `m3` are 0.112 wide and 0.888 apart. `deep` gives the reaches, with nothing above and with the plate:

| | crossing | behind | opposite | neighbour |
|---|---|---|---|---|
| `r(nothing)` | 0.189664 | 0.208631 | 0.189664 | 0.272884 |
| `r(plate)` | 0.145895 | 0.160485 | 0.182376 | 0.20991 |
| `r` | 0.164744 | 0.181218 | 0.185515 | 0.237028 |
| `f` | 0.276744 | 0.293218 | 0.297515 | 0.349028 |

`m1`: `h3 = 1.7`, `d = 0.590502`, `S3 = 0.742195`. The answer: left 0.0407302, right 0.0407302, `m3` 0.0218313, `m2` 0, `m1` 0.0241295, `ground` 0.0075258, `m5` 0.0375958.

**An end between two unlike neighbours.** `m3`, 0.1 wide of mask 1, 0.1 to mask 2 on the left, 0.5 to mask 1 on the right, 2 um long, a stop at its end, plates on `m1` and `m5`. The end is 0.122 wide in silicon. From the patterns of ends, a line between `w0` and `w4`:

| | `n` | `b` | `a` |
|---|---|---|---|
| lone | 0 | 0.00201578 | 0.00202422 |
| left, gap 0.108 | 0.00138951 | 0.000670856 | 0.000673953 |
| right, gap 0.478 | 0.000420243 | 0.00159491 | 0.00160181 |

`v` is 1 and 1: the piece has the same planes as the patterns. `E(below) = sqrt(0.000670856 * 0.00159491)`. The end has: left 0.00154105, right 0.000466074, `m2` 0, `m1` 0.00103439, `ground` 0, `m4` 0, `m5` 0.00103901.

**Metal ahead.** `m3`, 0.1 wide of mask 1, 2 um long, 0.1 to mask 2 on the left, which stops where the wire does, and nothing on the right; ahead of its end a pad of mask 2, `across` [-0.05, 0.05] `along` [2.15, 2.4]. At load: `s0 = 0.151057`, `t0 = 0.25`, `w = 0.08`, `g = 0.1`; a neighbour that stops keeps 0.408616 of its `E`, and 0.392857 of what it loses goes below and 0.464286 above.
The end is 0.0025 longer than drawn, so `d = 0.1475`; the pad is from -0.061 to 0.061 in silicon and `t = 0.25` long. There `A(across) = 0.00560158`, `A(pad) = 0.00265257`, so `Q = 0.47354`, `s = 0.211127`, `z = 0.154267`. Nothing is beside it or nearer. `k = 0`, `j = 0.3`, `P = 0.505667`, so the growth over the charge is 0.309154 before the shields.
The neighbour leaves `h(A) = 0.761761` of the charge and `h(G)/h(A) = 0.999982` of the growth over it. The metal around, which is that of the patterns, leaves 1 and 1. The smaller ones count: the pad gets 0.00272412, and the total of the end grows by 0.000842156. With what the neighbour loses by its stop, but before the pad: left 0.000715501, right 0, `m2` 0, `m1` 0.0015697, `ground` 0, `m4` 0, `m5` 0.00164879. In the end: left 0.000526006, right 0, `m2` 0, `m1` 0.000567088, `ground` 0, `m4` 0, `m5` 0.000958932.

**Two pieces ahead.** The same wire alone; ahead of it a long wire, `across` [-0.3, -0.02] `along` [2.2, 3.2], and a wire across that it meets, `across` [-2, 2] `along` [2.45, 2.55], both of mask 2. The end is 0.01 longer than drawn. In silicon, nearest first:

| | `d` | `u0`, `u1` | `t` | `Q` | `s` | `z` | `k` |
|---|---|---|---|---|---|---|---|
| long | 0.19 | -0.3152, -0.0048 | 1 | 0.465076 | 0.242731 | 0.17746 | 0.75 |
| across | 0.434 | -2, 2 | 0.112 | 0.43037 | 0.459537 | 0.328597 | 0 |

The long one takes the front from -0.49266 to 0.17266, so the wire across gets what is to the right of 0.17266. With `A(across)` of 0.00494171 and 0.00288267 at the two distances they get 0.00397291 and 0.00182188, and the total grows by 0.00199278. The end: left 0, right 0, `m2` 0, `m1` 0.000304872, `ground` 0, `m4` 0, `m5` -6.68813e-05.

**An end near metal on both sides.** `m3`, 0.1 wide of mask 1, alone, 3 um long with a stop at its end; on `m2` metal along [2.5, 2.9] and on `m4` a wire along [3.05, 3.15] of mask 1, both far across; `m1` and `m5` plates. Nothing is beside them, so `s` is the largest spacing of the points:

| | `W` | `p` | `c(s)` | `(W + q(W))/2` | itself, below, above, all groups, after step 2 |
|---|---|---|---|---|---|
| `m2`, 0.4 wide | 0.4 | -0.3 | 0.144494 | 0.313393 | 0.0578359, 0.011272, 0.0393338, 0.026666 |
| `m4`, 0.1 wide | 0.12 | 0.1 | 0.144494 | 0.15698 | 0.016715, 0.00680684, 0.0159886, 0.0153855 |

`E0` is 0.00159953 below and 0.00160047 above, `E` 0.00201578 and 0.00202422; each of the four numbers counts `E/E0` of its side times. Then what the metal above changes below is taken from what `m2` and the planes there have, in proportion, and the other way round. The end: left 0, right 0, `m2` 0.08548, `m1` -0.0270444, `ground` 0, `m4` 0.0462677, `m5` 0.0450071.

**A factor between masks.** `m3` in the corner `factors`, 0.15 wide of mask 1, 0.15 to mask 2 on the left and 0.4 to mask 1 on the right. `mask_factor` at these drawn spacings is 1.2 and 1. The answer: left 0.0591252, right 0.014749, `m2` 0, `m1` 0.0444932, `ground` 0, `m4` 0, `m5` 0.0379213; without a factor, in `typical`: left 0.0538664, right 0.014807, `m2` 0, `m1` 0.0449325, `ground` 0, `m4` 0, `m5` 0.0379788.

**A neighbour that ends.** `m3`, 0.1 wide of mask 1, 2 um long, with a neighbour of mask 2 at 0.2 on the left, which ends at 1 along it, and nothing on the right; on `m2` two wires far across, along [0.8, 0.9] and [1.1, 1.2], and nothing on `m4`. The next metal in line with the neighbour is 0.2 away, so `h = 0.1`. In silicon the gap is 0.201333. At the gaps 0.1, 0.2 and 0.4 the patterns give 0.05, 0.06 and 0.07 for `far`, and 0.02, 0.0349999 and 0.0499902 for `near`, so at this gap `far = 0.0601325` and `near = 0.0351984`. With `c0 = 0.144494` the stretch is from 0.711012 to 1.28899. There `f2(crossing)` is 0.824894 below and 0 above, and `f = 0.412447`. So `R = 0.0498485` without metal in line, and 0.0426001 with it.

**A cut on a pin.** `v3`, 0.06 by 0.08 as drawn and 0.1 by 0.1 in silicon, on a pin below that covers 0.8 of it, has 0.9 of the frame, is 0.3 wide, and goes 0.03 and 0.15 past the cut. Beside the pin others are at 0.1 on the left and nowhere on the right; beside the metal above at 0.3 and 0.12, and ahead of one of its ends at 0.2. The gaps of the patterns are 0.1, and 0.5 below and 0.4 above.

| | |
|---|---|
| Sides | `t` is 1 and 0 below, 0.111111 and 0.777778 above; the mean 0.472222 |
| Metal ahead | `t = 0.333333`, times 0.25: `e = 0.0833333`. So 0.516204 stands for the mean |
| Width | `v = 0.111`, and the pin counts as 0.221778 wide |
| Length | `l1 = 0.025`, `l2 = 0.2`: 0.0876781 and 0.861654, the mean 0.474666 |

| fF | It ends | It goes on | For this length |
|---|---|---|---|
| On a pin 0.1 wide | 0.0126134 | 0.00858102 | 0.0106994 |
| On a pin 0.25 wide | 0.00806481 | 0.00554861 | 0.00687046 |

The wider one has the part 0.915165, which gives 0.00719528. Without a pin it is 0.00254861, so the cut adds `0.8 * 0.00719528 + 0.2 * 0.00254861 = 0.00626595` fF.

**Resistance.** `m3`, 0.25 wide of mask 1, 0.15 and 0.3 to mask 2, 3 um long, at 85 degrees: `Wr = 0.28`, thickness 0.2, `rho = 0.043`, `F = 1.15816`, so `ohm = 2.6679`.

## Where the numbers come from

Patterns and geometry are of each kit. The numbers that stand on this page are the same for all kits, and were chosen once, on the open stack of sky130, against a field solver.

- **Metal by its rectangles.** The twelve numbers `short`, `long` and `t`, the part `gap/3`, the gap of `3 h` at which the reach is read and the bound `4 a` are from solved layouts of lone wires, wires with close and far neighbours, and ends, short metal and long wires above or below them. The twelve are rounded to steps of 0.05. That `x` is kept within `D` is for speed; `K` is divided by its value at `D`, so nothing is lost in the sum.
- **The second layer.** Reach, spread and power are of each kit, from its `row` records. The form `r tanh(gap/r)` of the move is a choice. So is the range of the spread, 0.5 to 3, which keeps a strange record from giving a strange curve.
- **The third layer.** The powers, 1 below and 1/2 above, are rounded from solved rows.
- **Ends.** `3 c0`, `4 c0` and `4.5 c0` are from solved ends near crossing wires. The line in `sqrt(d)` for metal ahead is the best of four forms. That metal more than `8 w` wide is a wire across, and that the charge ends at twice the last distance, are choices that were not varied.
- **Neighbours that end.** The form for metal in line, its power 1.7 and the stretch of `2 c0` are from solved ends on made-up stacks and on sky130. Only ends that face each other in one line and with one width were solved, so metal that is aside or has another width counts by assumption.
- **Cuts.** The line in `1/gap`, the mean of the four sides, that each side of a pin counts for itself and how its length does are from solved cuts of sky130, and so are the parts 0.25 and 0.18 of metal ahead of an end. That metal ahead counts straight ahead of the cut, and not over the whole width of the pin, is from five cuts in routed nets of sky130, drawn by lot: it is nearer to the solver on four of them. That a cut on a pin in part has that part of both values is a choice.
- **Choices without data.** A term that is less than 2 % of the total (the `0.02` of section 5), or a change that is within the tolerance of the solver (`asked` in section 6), gets no correction of its own, and between once and twice that it comes in bit by bit: so the noise of a solver is not taken for an effect. A pair of planes with a weight of at most 0.01 can change a sum by about 1 % at most, and may be missing. The floors `0.001 cs` and 0.0001 fF keep a logarithm from a zero.

## Known limits

- The width of a neighbour counts for its etch and for its bottom. Its charge is that of the patterns, where it is as wide as the wire, and it has nothing on its other side. A second neighbour would be one more record, and a new rule.
- A caller that gives `width` and `spacing` for crossing metal that stops over the wire or runs beside it gets the mean of a row that is not there. Such metal needs its rectangles.
- Metal beyond the third layer is left out. The top metal of a stack whose next layers are empty gets too little.
- A lone wire along on the second layer, with nothing behind it, acts less close beside the wire than the rule has it, and more further out. The rule uses the mean of the solved places of a row and the one over the middle only.
- Metal ahead of an end gets a little too much, and the total of the end with it. Very close to the end the planes lose too much for it and the crossing wires too little, which cancels in the total.
- A pad that is shorter than its ends reach, with a wire across close ahead of both: each end loses as if a long wire were behind it. Both together can lose more to a far layer or the ground than the pad has there. One free end is enough when the pad is no longer than the end reaches.
- Two short pads beside each other that both end have no pattern. Saying that the neighbour stops takes too much from it there.
- Between close neighbours, over metal that stops over the wire or runs beside it, as cell pins and the pads of vias, the neighbours and the planes get too much and the metal on the next layers too little. It grows with the length of the wire.
- Not tested for ends: wires of our own that are wider, a pad of our own wire beside neighbours, a second layer that is no plate, and how the rest divides between below and above.
- A wide wire alone on the next layer, far from others like it, gets too much from a wire that it crosses, and the ends of that wire take a part of this back.
- An end without neighbours on the layer below the top one, with nothing above, gets too little, because its patterns have a plate above.
- A small piece of metal right below a wire can get too little, and metal further to the side too much.
- Metal of the next layer that stands beside a short piece gets too much when it is near, and the total of the piece is too high. Far to the side it gets too little or nothing. The layer behind it gets that part then, and the total hardly changes.
- The totals of routed nets were compared with a field solver on sky130 in all five corners. In the two corners with high capacitance they are too high, most of all those of short nets. The change from the typical corner to the one with low resistance and high capacitance is too large, by more than the limit that was set before the test. The cause is not known.
- In a corner that changes widths, metal on the next layers moves at its ends too, along the wire that is asked for. The wire itself moves at its sides, and at its ends only when the file has `line_ends`. A file does not say whether the ends of metal move with its sides.
- Damage that differs much from side to side, or much from the dielectric around it, is not known well from two solved amounts.
- Metal of the next layer far to the side, with neighbours of the wire between, gets too much, and the neighbours on the layer of the wire a little too little.
- Metal of the next layer that runs along right under or over a wire, for long and with nothing else there, makes the total too low.
- Capacitance does not follow the density.
- With one layer above, the mix of two sets of records is between a share of 0 and of 1 on the second layer below, and was not measured between. With one layer below there is no such mix.
- Metal ahead of a pad or a pin at a cut that is only as wide as what it faces counts like a wire across, which is too much. A cut that is not square was not solved, and neither was a pin that covers a part of the cut with metal ahead of it. How a pin with a corner counts was found on cuts in routed nets of sky130, and nothing else tests it. Nothing is known of a neighbour that lies beside the pad and ends before the cut, of several cuts side by side, or of other metal of the net beside the cut, which counts as none.
- Metal ahead of a cut counts in full however little of the cut it faces. For a contact near the end of a long flat pin the value is still too high. This was solved for one contact.

The size of these errors is in the file [`ACCURACY.md`](https://github.com/craft-eda/open-tech/blob/647adb91ab8c510e443147b09b7947c4a135b892/ACCURACY.md) of craft-eda/open-tech, beside the model files that they were measured with.

## In the code

`sc_rcmodel::rule`. What depends on the file only is made once for a corner: curves with their slopes, ratios, reaches. What depends on a wire and its neighbours is made once for that wire, a pair of planes when it is first asked for. A piece then takes the weights, and one short curve for each term of its crossing wires. Metal by its rectangles is put in order once: with `Rule::next_metal` for all pieces of a wire in a window, else for each piece.

The functions named here are helps of this crate and no part of the rule; another reader need not have them. `Rule::plates`: the height between the metals of two layers, and `e0 / sum(t / permittivity)` over what is between them, the top linings of the lower one included, with `e0 = 0.0088541878128 fF/um`. `Rule::next_reach`, `Rule::second_reach`, `Rule::third_reach`, `Rule::end_reach` and `Rule::ahead_reach` say how far from a wire a caller has to look for metal, and `Around::needs_third` whether it has to look for the third layer.

`cargo bench -p sc-rcmodel` measures a question on the made-up file.

## What would change it

A released rule never changes. A better one gets the next number, and a tool says which one it used.
