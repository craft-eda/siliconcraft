---
title: Delay calculation
---

## Decision

The timer reads cell delays from a packed library through one trait, `DelayCalc`, in one of two modes. The knob `timing.delay_calc` chooses the mode; the default is `estimate`.

| Mode | Cell delay and slew | Use |
|---|---|---|
| `estimate` | the fitted plane and slew line of the arc (see "Cell delay model"), with the gain clamped to the fit range | placement, synthesis and optimisation loops |
| `correlate` | the NLDM tables: bilinear inside, linear extrapolation outside, never clipped | correlation and reports |

### Packed library

`PackedLib::build(&LibSet)` copies the timing data of every cell into flat arrays:

- one `Vec<f64>` holds all table axes and values; a `TableRef` names the ranges of one table;
- cells in `LibCellId` order, and the arcs of one cell in `.sclib` order, so an arc position never changes;
- per pin: the input capacitance for a rising and a falling edge (the plain capacitance when the library gives no edge capacitance) and the thresholds, with the pin overrides applied;
- per arc: pins, kind, unateness, whether it has a `when` condition, the delay, output slew and constraint tables by edge, an index into the list of fits, the plain capacitance of the `from` pin and the fixed delay of a unit-delay library.

Arcs that share one table record or one fit in the library share one packed copy. Each arc keeps the fit and the tables of its own library, so a set with two threshold-voltage libraries needs no global choice.

`TIM0305` (error) is raised when a delay table has no transition table for the same edge; the reference requires them together (Liberty Reference Manual R-2020.09 p329). `TIM0306` (error) is raised when a table axis has a variable that its table kind does not allow (p67): a delay or transition table takes the input transition and the output load, a constraint table the constrained and the related pin transition. Both name the cell, the arc and the table. A table that breaks the shape rules (axes finite and strictly increasing, `var_2` and `index_2` agreeing, the value count matching the axes, all values finite) is `TIM0001`, since a validated `LibSet` never has one. `TIM0304` (note) counts the arcs of each kind that M1a does not time: recovery and removal (#123), minimum pulse width and non-sequential checks (#124). They stay in the arc list.

### Table lookup (correlate)

Inside the axes the value is the bilinear interpolation of the four neighbouring points. Outside an axis the value follows the line through the two edge points of that axis; it is never clipped to the table. A one-point axis is flat along it, and a constant table returns its value. A grid point returns the stored value bit for bit. The meaning of an axis comes from `TableVar`, so a table with the load on the first axis and one with the slew on the first axis agree.

The Liberty User Guide Vol. 1 R-2020.09 (p244) says, about the tables of the transition degradation, that a linear function "can be represented with four table points" because the interpolation and extrapolation mechanism is linear. We apply that linear rule to every table. The two-axis form (one axis after the other) and the edge-cell extension outside the grid are our reading of it. A result below zero, which an extrapolation can give, is not clamped (spec section 4); debug builds count such results (`negative_results`).

### Estimate

The gain is `h = C_load / C_in`, where `C_in` is the plain capacitance of the `from` pin, the value the fit was sampled with. The fit clips the slew to its range but not the gain, so the estimate clamps `h` to `[gain_lo, gain_hi]` before it evaluates both the delay plane and the slew line. This follows spec section 4; the error of the fit outside the sampled gain has not been measured. A query whose gain or slew lies outside the range is marked `clamped` in the result; the caller counts them and reports one `TIM0303` note with the count. A synthetic fit (`samples == 0`, the Bookshelf library) has no sampled range and is never clamped. If the fit has no slew line, the transition table is read at the evaluated load.

An arc that has a delay table but no usable fit reads its tables in estimate mode, with extrapolation and no clamping. A fit needs tables for both output edges and a `from` pin with capacitance. `PackedLib::estimate_fallback_note` gives one `TIM0302` note with the count and the first three arcs. `line_at_slew` is `None` for these arcs. An arc has no model for an output edge when its table for that edge is missing (a non-unate arc with a `cell_fall` table only): `DelayCalc::arc` returns `None` and no value is invented.

`PackedLib::line_at_slew` returns the logical-effort line `d = p + g*h` of an arc at a fixed input slew, for sizing loops.

### Arc semantics

- A positive-unate arc maps rise to rise and fall to fall, a negative-unate arc maps rise to fall and fall to rise, and a non-unate arc maps each input edge to both output edges (`out_edges`).
- The input slew of an evaluation is the slew of the input edge that causes the output edge.
- All `when` arcs between the same two pins apply, because there is no case analysis. Late takes the larger delay and slew, early the smaller (`merge`). The same rule merges the slews of the arcs that meet at one pin.
- A check arc (setup, hold) reads its constraint table by the edge of the constrained pin: the constrained-pin transition axis takes the data slew and the related-pin transition axis takes the clock slew. Both modes read the table, since constraints are not fitted.
- A unit-delay library gives its delay and slew 0 in both modes.
- The load passed to an arc is the total capacitance for the lumped driver model; the effective capacitance replaces it for the Ceff model. The pin part of the load is the sum of the sink pin capacitances for the edge at the sinks, added in sink order (`pin_load_ff`). Wire capacitance is never part of a pin capacitance.
- There is no derating argument in M1a.

### Why the fit clamps and the tables extrapolate

The fit has a measured error only on the region it was sampled on (gains 0.5 to 4.25, slews 0.25x to 8x the reference slew; see "Cell delay model"). The slew is clipped to the range by the fit itself; on sky130 the median error at 16x the reference slew is 47.7 ps. The gain is clamped because spec section 4 says so; no gain measurement exists yet. A table is the reference data of the correlation. Clipping its input at the edge would give a constant delay where the table still has a slope, and the correlation would then measure the clip instead of the model. The linear continuation of the edge cell keeps the slope of the table.

## Evidence

Source: Liberty User Guide Vol. 1 R-2020.09 p244 (linear interpolation and extrapolation of the transition degradation tables); Liberty Reference Manual R-2020.09 p67 (variables of delay and constraint tables) and p329 (delay and transition tables come in pairs); I. Sutherland, B. Sproull, D. Harris, *Logical Effort: Designing Fast CMOS Circuits*, Morgan Kaufmann, 1999 (the gain-normalised form of the fit).

Measured on sky130 `sky130_fd_sc_hd`, corner `tt_025C_1v80` (437 cells, 1363 arcs with delay tables):

- At every grid point of 20 combinational arcs, both rise and fall, `lookup` and the correlate calculator return the stored delay bit for bit (test `sky130_correlate_equals_table_at_grid_points`).
- 42 arcs with delay tables have no fit, so estimate mode reads their tables and reports one `TIM0302` note. All 42 are asynchronous clear and preset arcs with a table for one output edge only; the fit needs both edges.
- The library has 29 + 15 recovery arcs, 29 + 15 removal arcs, 12 + 12 non-sequential arcs and 113 minimum pulse width arcs, which give seven `TIM0304` notes.

The `timing.delay_calc` knob is `proposed`; not measured. The default `estimate` is the mode the spec names for placement and optimisation loops.

## Revisit when

- the correlation shows a default other than `estimate` is better for the optimisation loops;
- the one-edge arcs matter for accuracy in estimate mode (a one-edge fit in the library build);
- extrapolation far beyond a table shows errors that a clip or a quadratic continuation avoids, or negative results (`negative_results`) turn out to be frequent;
- a sizing loop needs gains beyond the fit range;
- derating (#122) or case analysis (#127) changes the merge of `when` arcs.
