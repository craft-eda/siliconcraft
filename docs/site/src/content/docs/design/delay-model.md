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

The output slew is stored as the line `s_out = f + g*h`.

The fit is least squares on 16 gains (0.5 to 4.25, step 0.25) times 9 log-spaced slews (0.25x to 8x the reference slew). The values come from bilinear interpolation of the NLDM tables. Points outside a table are clipped to it and counted.

The reference slew is the fixed point of the smallest inverter driving 4x its input capacitance (FO4).

If the log term makes delay fall with slew inside the table range, that arc edge is refitted without the log term, with a note.

`Fit::at_slew(s)` reduces the plane to the logical-effort line `d = p + g*h` at a fixed slew. Sizing loops use that line. Timing uses the full plane with propagated slew.

The knobs are hashed into the `.sclib` input hash. Their provenance is `measured`: they are the values this page's measurements chose.

## Evidence: sources

- Logical effort, for the gain-normalised linear delay `d = p + g*h`: I. Sutherland, B. Sproull, D. Harris, *Logical Effort: Designing Fast CMOS Circuits*, Morgan Kaufmann, 1999.
- FO4 as a technology-independent delay and slew reference: D. Harris, R. Ho, G.-Y. Wei, M. Horowitz, "The Fanout-of-4 Inverter Delay Metric", 1997.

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
- Output slew as a constant per arc: 13x to 42x worse than a line in gain. A slew term in the output-slew fit gains little.
- The log term makes delay fall with slew in 3.4 % of sky130 arc edges and 2.1 % of ics55 LVT arc edges (none in RVT and HVT). Hence the guard.
- No fit in any variant had a negative gain slope.

## Implementation check

On sky130 the lib build reproduces the FO4 slew (68.04 ps with `inv_1`). The build fits all 1321 arcs that have delay tables, not only the 1178 combinational ones. The median fit residual (rms over the 144 samples) is 2.8 ps. The guard refits 93 arc edges (3.5 % of the fitted edges).

A few three-state enable arcs keep a negative slew slope after the refit (warning `LB0034`): their Liberty tables themselves fall with input slew, and the fit follows the table.

## Revisit when

- placed-design slew distributions show most slews above 8x FO4;
- correlation against a signoff timer shows errors above the table numbers;
- a library has statistical variation (sigma) tables; sigma is not fitted yet.
