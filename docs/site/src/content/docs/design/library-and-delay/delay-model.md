---
title: Cell delay model
---

## Decision

Each timing arc and output edge stores a delay plane:

```text
d = a + b*h + c*s + e*ln(s)
```

- `h` is the gain: the load over the input pin capacitance.
- `s` is the input slew in ps.

The output slew is stored as the plane $s_{out} = f + g\,h + k\,s$. The input-slew term follows the alpha-power law, in which the output transition of a gate depends on the input transition as well as on the load [@sakurai90]. $k$ is fitted in the same least squares as $f$ and $g$ over the samples of the transition table, and is 0 when the table has no slew axis. The timer reads the plane at the input slew clipped to the range of the delay fit. A fit with a negative $k$ (the slew would fall as the input slew rises) is made again without the column, with the note `LB0129`. Over the 2658 slew fits of sky130 `tt_025C_1v80` the root mean square of the residuals over the 144 samples is, for the line $f + g\,h$ and for the plane (after that refit): median 2.16 and 0.84 ps, 90th percentile 24.46 and 4.20 ps, maximum 34.86 and 7.30 ps. 290 of the 2658 fits (10.9 percent) have a negative $k$ before the refit (the smallest is -0.022); none has a negative $g$. For those 290 the line fits as well as the unconstrained plane (median 0.39 against 0.38 ps). The ics55 libraries are not in the build of this repository, so their count is not measured here. On `a21oi_1` (pin `A1`, rising output) at gain 1 the table gives 81 ps at an input slew of 50 ps and 84 ps at 150 ps; the line gives 91 ps at both, the plane 82 and 90 ps ($f$ = 34.9, $g$ = 43.1, $k$ = 0.078, against $f$ = 48.0 for the line). The slew input is clipped to the range of the delay fit (8 times the reference slew at most) and the clip is the range of the fit samples (`lib.fit.slew_lo`, `lib.fit.slew_hi`), widened only with them: the gain-mode worst slack of the post-map netlists of `serial_link.default` and `ibex.minimal` is -602.5 and -6620.6 ps with the clip and -725.3 and -6694.5 ps without it (the tables on the buffered netlists give +316.6 and -6548.3 ps), so the clip is closer on both.

An arc with a delay table for one output edge only (an asynchronous clear or preset arc, such as `RESET_B -> Q`) gets a plane for that edge. The other edge is absent in `FittedDelay` (`rise` or `fall` is `None`, and so is its slew fit). The `.sclib` validator accepts exactly one edge missing, never both. The method is the same as for two edges; only the set of edges changes.

The fit is least squares on 16 gains (0.5 to 4.25, step 0.25) times 9 log-spaced slews (0.25x to 8x the reference slew). The values come from bilinear interpolation of the NLDM tables. Points outside a table are clipped to it and counted.

The reference slew is the fixed point of the smallest inverter driving 4x its input capacitance (FO4).

If the log term makes delay fall with slew inside the table range, that arc edge is refitted without the log term, with a note.

`Fit::at_slew(s)` reduces the plane to the logical-effort line $d = p + g\,h$ at a fixed slew. Sizing loops use that line. Timing uses the full plane with propagated slew.

A slew in a Liberty table is the time between the lower and upper slew thresholds, and a delay is measured between the input and output thresholds. The library stores the thresholds, so a timer can relate its slews to the table slews (`Library.thresholds`):

- `input_threshold_pct_rise`, `input_threshold_pct_fall`, `output_threshold_pct_rise` and `output_threshold_pct_fall` default to 50 percent ([@liberty-rm, pp. 26 to 27, 29]).
- `slew_lower_threshold_pct_rise` and `_fall` default to 20 percent, `slew_upper_threshold_pct_rise` and `_fall` to 80 percent [@liberty-rm, pp. 31, 32].
- `slew_derate_from_library` defaults to 1.0 [@liberty-rm, pp. 30 to 31].

A value the library does not set takes the default and gives note `LB0050` with the attribute and the page. Every percentage must lie strictly between 0 and 100 and the derate in (0, 1]; else `LB0051`. The lower slew threshold must be below the upper one for the same edge (equal is refused); else `LB0052`. The `.sclib` reader rejects the same as `SCL0009` and `SCL0010`. The reference says "between 0.0 and 100.0" and "between 0.0 and 1.0" without naming the ends; the open and closed ends above are our reading.

A pin may set `input_threshold_pct_rise`, `input_threshold_pct_fall` and the four slew thresholds [@liberty-rm, pp. 253, 276 to 278]. `MasterPin.thresholds` holds one optional value per attribute; a set value overrides that attribute only and the others come from the library. The lower and upper slew thresholds of a pin are checked against each other with the library value standing in for the one the pin does not set.

A library built from several Liberty files takes `Library.thresholds` from the first file. A cell of a further file whose library-level thresholds or derate differ from those of the first file carries its own values on its pins, for every attribute that differs and that its pin does not set itself (`output_threshold_pct_rise`, `output_threshold_pct_fall` and `slew_derate_from_library` have no pin attribute in the reference and are stored in the same optional fields). The timer reads the sets per pin (`PinThr`). A slew is the span of the waveform between the slew thresholds divided by the derate, so on every hop from a driver pin to a sink pin (`prop::fwd::sink_hop`: a net with no wire, the lumped sink and the base term of the Ceff sink) the slew of the driver's table is multiplied by `(sink span / sink derate) / (driver span / driver derate)` before the sink adds the growth of its wire: a waveform of 100 ps between 10 and 90 percent is 75 ps between 20 and 80 percent. When the two pins have the same slew thresholds and derate the factor is exactly 1 and nothing else is computed, so a library with one set is timed as before. When they differ, a net with no wire or a lumped sink also adds the time the ramp takes between the output threshold of the driver and the input threshold of the sink; the Ceff sink already measures its crossings at the thresholds of both pins. The transition limit of a sink pin is checked on the slew in the convention of that pin. Clock tree synthesis takes the wire slew from the input pin of the first buffer of `cts.cells` and warns (`CTS0031`) when the other buffers measure slews between other thresholds.

`Library.source_units` holds the Liberty `time_unit` and `capacitive_load_unit` in ps and fF (for `1ns` and `1 pf`: 1000 and 1000). It is `None` for the synthetic library of a Bookshelf design, which has no Liberty source, no slews to which thresholds apply (its arcs are `DelayKind::Unit`) and the published defaults as thresholds, without a note.

The knobs are hashed into the `.sclib` input hash. Their provenance is `measured`: they are the values this page's measurements chose.

## Evidence: sources

- Logical effort, for the gain-normalised linear delay $d = p + g\,h$ [@sutherland99].
- FO4 as a technology-independent delay and slew reference [@fo4-97].

## Evidence: measurements

Method: the error is the absolute difference between the fitted delay and the bilinear interpolation of the NLDM table, on 16 gains from 0.5 to 4.25. Slew regions are multiples of each library's own FO4 slew. The measurements use the combinational arcs; the lib build fits all arc kinds with delay tables.

Libraries:

- sky130 `sky130_fd_sc_hd`, corner `tt_025C_1v80` (1178 combinational arcs; FO4 slew 68.0 ps).
- icsprout55 `ics55_LLSC_H7CR`, `H7CH` and `H7CL`, corner `typ_tt_1p2_25`, release v1.10.103 (about 6600 combinational arcs each; FO4 slew 53.6, 86.5 and 49.5 ps).

Error: the absolute delay error against the NLDM table over gain 0.5 to 4.25, as a median in ps.

Regions:

- near: slew 0.25x to 4x FO4;
- table: the full table slew range;
- 8x: slew at 8x FO4.

Each cell is near / table / 8x.

| model | sky130 | ics55 RVT | ics55 HVT | ics55 LVT |
|---|---|---|---|---|
| line in gain, all table points | 53.4 / 64.8 / 62.1 | 24.2 / 28.5 / 35.1 | 42.9 / 52.9 / 123.1 | 16.3 / 18.6 / 24.9 |
| line in gain at FO4 slew | 15.3 / 22.5 / 130.7 | 9.3 / 12.5 / 61.6 | 19.4 / 26.5 / 160.2 | 7.5 / 10.5 / 45.0 |
| plane, all table points | 9.4 / 13.4 / 28.0 | 5.5 / 6.3 / 6.8 | 5.3 / 5.8 / 7.4 | 4.8 / 5.5 / 6.2 |
| plane, 0.25x to 4x | 1.1 / 2.1 / 27.0 | 1.2 / 2.0 / 22.3 | 1.6 / 2.1 / 36.8 | 1.1 / 1.9 / 18.5 |
| plane + ln s, 0.25x to 4x | 0.7 / 1.5 / 21.1 | 0.7 / 1.2 / 13.4 | 1.0 / 1.5 / 25.6 | 0.5 / 1.1 / 10.6 |
| **plane + ln s, 0.25x to 8x (chosen)** | **1.6 / 2.7 / 2.6** | **1.4 / 1.9 / 2.4** | **2.6 / 3.3 / 4.4** | **1.1 / 1.5 / 1.9** |

The chosen model costs about twice the near error of the 4x fit and removes the large error at 8x. No variant is safe at 16x (sky130 median 47.7 ps).

Alternatives measured and rejected:

- A line in gain sampled at one slew is exact at that slew only. Moving the sampling slew (1x to 3x FO4) only moves where it is accurate.
- One line for rise and fall averaged: 1.5x to 3.5x worse than separate edges.
- Several arcs between the same pins merged by taking the per-sample maximum: the maximum error rises 2.6x to 5.7x.
- One parameter set per function averaged over drive strengths: 7 % to 34 % worse.
- Output slew as a constant per arc: 13x to 42x worse than a line in gain.
- The log term makes delay fall with slew in 3.4 % of sky130 arc edges and 2.1 % of ics55 LVT arc edges (none in RVT and HVT). Hence the guard.
- No fit in any variant had a negative gain slope.

## Implementation check

On sky130 the lib build reproduces the FO4 slew (68.04 ps with `inv_1`). The build fits all 1363 arcs that have delay tables, not only the 1178 combinational ones: 1321 with two edges and 42 asynchronous clear and preset arcs with one. Every build ends with one note (`LB0043`) that summarises the fit quality. For sky130 it reads: 2684 fitted edges; rms residual over the 144 samples: median 2.74 ps, 90th percentile 5.89 ps, maximum 11.82 ps; 29.9 % of the edges have a largest residual of at most 5 ps; the guard refits 93 edges (3.5 %).

One-edge arcs: the 42 sky130 arcs (asynchronous clear and preset) were measured with the error metric above, on the chosen model, in the three regions. Pooled over the 42 edges, the median is 1.2 / 1.6 / 1.6 ps (near / table / 8x); the same measurement over the 2356 combinational edges of the 1178 combinational arcs gives 1.7 / 2.3 / 2.7 ps, against 1.6 / 2.7 / 2.6 ps in the chosen-model row above. The pooling is the same (combinational edges); the measurement was redone on the lib build output, so it includes the guard refits (93 edges) and the table region uses 9 log-spaced slews over each arc's own range. The experiment script behind the row above is not kept, so I did not isolate which of these causes the difference. The table-range figure differs most. The 90th percentile of the one-edge arcs is 3.6 ps near and 3.5 ps at 8x, and the largest error 7.0 ps near and 8.9 ps at 8x. Over the full table range the 90th percentile is 234 ps, from slews far above 8x where the fit is not meant to hold (two-edge arcs: 74 ps). The one-edge arcs are not worse than the two-edge ones.

A few three-state enable arcs keep a negative slew slope after the refit (warning `LB0034`): their Liberty tables themselves fall with input slew, and the fit follows the table.

## Scope

The per-arc fits are for sizing and timing, once a cell is chosen. Mapping before sizing needs a cost per function, not per cell, so it needs a model that does not depend on the size.

We measured the cost of a sizeless family model on the same libraries:

- Cells are grouped into families by function, pins and cell family stem. The family line $d = p + g\,h$ is fitted by least squares over all sizes at the FO4 slew.
- The median error against the NLDM table is 7.9 / 2.8 / 4.0 / 2.4 ps on sky130 / ics55 RVT / HVT / LVT. The plane of each cell at the same slew has 2.1 / 1.6 / 3.1 / 1.2 ps.
- The family error grows away from the FO4 slew. At 0.5x and 2x the FO4 slew the median error is 13.8 / 21.8 ps on sky130, 7.8 / 12.8 ps on RVT, 16.8 / 29.0 ps on HVT and 6.3 / 10.1 ps on LVT. The plane of each cell stays at 0.6 to 1.9 ps.
- The gain slope `g` changes by about 10 % across drive strengths (relative standard deviation 9 to 14 %, median over families), so size independence holds only roughly.
- One `(p, g)` per family cannot choose a size. It always predicts the largest valid size as best, which is right in 75 to 86 % of the cases, against 97 to 98 % for the cell planes.
- Families must not mix stems. Grouping buf with clkbuf and dlygate gives errors up to 77 ps.

## Revisit when

- placed-design slew distributions show most slews above 8x FO4;
- correlation against a signoff timer shows errors above the table numbers;
- a library has statistical variation (sigma) tables; sigma is not fitted yet.
