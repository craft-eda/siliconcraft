---
title: Sizing bound model
---

## Decision

The sizing bound is claimed in one delay model, built from the NLDM tables of each cell, and nowhere else. It is not a bound on the sign-off timer or on silicon. The distance from the model to our timer and to the judge is printed beside every number the model gives, by `bench timing-correlate --placed DIR --bound`.

The crate `sc-size` holds the model. It takes library masters and a plain `Network` (cells, pins, nets with the RC tree of their wire) and takes no timer and no design. `sc_cmd_timing::size_input::read_size_input` builds the `Network` from a checkpoint with the timer of the repair steps (`correlate`, Steiner wires, the kit RC of the run).

### Size coordinate

All cells vary in size, flops and buffers included. The sizes of a cell family (`sc_buffer::Sizes`, with the `synth.dont_use` of the run) get one coordinate: `x_i = C_ref,i / C_ref,min`, with `C_ref` the capacitance of the first input pin that has one and `C_ref,min` the least over the family. The least capacitance, not the least area, is `x = 1`.

### Delay model

The model is built from the NLDM tables of the library, one fit per arc and output edge for the delay and one for the output slew, taken over all sizes of the cell family at once. The size is a variable of the fit (`x`, the coordinate above), not a table index, so the solver has a continuous size and a delay that is a posynomial-compatible function of it: sizes as a continuous variable with a posynomial delay are the method of TILOS [@fishburn85] and of [@boyd05; @boyd07]. A fit per size would not interpolate between sizes, and one line per family (the fitted Liberty lines, one `a + b h + c s + e ln s` per arc) was measured too coarse: it is 1.4 ns below or 2.2 ns above the timer at the median endpoint of `ibex.minimal`.

Each fit is a max-monomial, `v(s, c, x) = max_k exp(w_k0 + w_k1 ln s + w_k2 ln c + w_k3 ln x) - o`, with `s` the input slew, `c` the load and `x` the size coordinate, slopes `w_k1` and `w_k2` at least 0 and `o` a constant that is 0 unless a table value is near or below zero. Its logarithm is a maximum of affine functions of `(ln s, ln c, ln x)`, so it is convex after the change of variables. Each piece is a monomial, so a constraint `arrival >= arrival_in + piece` is a posynomial one [@boyd07]. The form is the max-affine function of [@magnani09] on the logarithms, the hard-max limit of the softmax-affine functions of [@hoburg16]. The softmax form is not used: it is above the maximum, so it is no minorant, and a bound needs one.

The model has two fits per arc and edge, in `sc_size::Group`:

- `env`, the one a bound uses, is a minorant of the table of every size: its delay and output slew are at most the table's at every node and between the nodes, for every slew of the domain and every load up to the output slew limit. Each piece is the solution of a small linear program (`lp.rs`, simplex) that maximises the sum of its heights at the samples of its own cluster, subject to being below every sample, so the maximum is below all of them. The samples are the nodes and two steps per table cell; the linear program takes in the points of a finer grid of fifteen steps per cell that its plane is above (cutting planes), so the bilinear interpolation of the timer is below the model's value nowhere on that grid; a last shift lowers the pieces by the largest excess left. Clusters start from planes added one at a time where the gap to the table is largest, and are refined by the highest piece. Pin capacitance `c_pin x` and area `a x` are linear in `x` with the least ratio over the sizes.
- `ls`, the least squares estimate, is a continuous optimum and is never called a bound. It is the max-affine fit of [@magnani09] (assign each sample to its highest piece, fit each piece to its samples, until the assignment stops) of the logarithm on six steps per cell, started from the clusters of `env` and bounded in the slopes (slew 0 to 2, load 0 to 1.5, size -2 to 1), because a cluster in which two variables move together otherwise gets steep slopes that are far off away from its samples. It is fitted on the region of the library's own fitted lines (gains and slews of `lib.fit.*`, the region of the cell delay model), not on the far corners of the tables where the tables saturate and no convex fit follows them.

The domain of a fit is the input slew from the largest first slew of the tables to the least of the transition limit of the input pin (the library default for a pin without one), the smallest last slew and the slew up to which the tables do not fall in any load column by more than 5 percent of the value or 2 ps: the delay measured between the 50 percent points of input and output falls, even below zero, at a very slow input, and a fit that does not fall in the slew must stay below the lowest later value. The load of each size is limited to where its output slew is within the transition limit. `env` clamps the slew from above to the domain and has no lower clamp; a load or slew outside the domain is outside the claim. The pieces count of a fit is 12 and falls to the pieces that are the highest at some sample (about 10 for a delay and a slew together).

A table the model cannot read has its own code and the group has no model: `SIZ0010` (an axis that is not a slew or a load, not positive and increasing, or a value that is not finite), `SIZ0011` (a program that did not finish), `SIZ0003` (no transition limit), `SIZ0004` (the cells of a group differ in arcs, or the domain is empty), `SIZ0006` (no reference pin, no output slew table), `SIZ0008` (missing library data). The reader then takes the cell as a group of its own and counts the fall back; a cell that fails alone is left out and counted.

The fit has a limit that no choice of pieces removes. The logarithm of a table is not convex in the logarithms of slew, load and size: the delay is sublinear in the slew over a decade and saturates at large loads. A minorant of such data in this form lies below it, by a few percent at the median and by tens of percent at the corners, and the bilinear interpolation of the timer, which is above the chords of a function that is convex in the logarithms between far nodes, takes some percent more. More pieces do not change this: 24 pieces gave the same errors as 8.

### Wire, load and clocks

The wire is the Elmore delay of the Steiner tree of the timer (`Timer::net_parasitics`) with the sink pin capacitances at their nodes. The driver sees the total capacitance, and the slew is not degraded by the wire. Both are optimistic against the timer, which uses an effective capacitance and a sink waveform; they are part of the measured model error. Clocks are ideal with no latency: an arc of a clock edge launches at time 0 with slew 0.

## Evidence

`bench timing-correlate --placed DIR --bound` on one `ibex.minimal` run of `bench corpus pnr --front-at 8000 --keep-steps uniquify,remap,repair` (sky130; the run reached 8024 ps against its target of 8000 ps). The netlist of `front_grt` has 14241 cells (13968 in a group of several sizes, flops included; 273 with one size only: 217 `a222oi_1`, 56 clock gates), 78 size groups, 14829 nets and 2282 endpoints.

Model minus table at the nodes of the tables of every size of the 78 groups (84703 nodes of each of the delay and the output slew, inside the domain and the load limit):

| Quantity | `env` p5 | `env` median | `env` p95 | `env` worst | `ls` p5 | `ls` median | `ls` p95 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Cell delay, ps | -179.0 | -17.6 | -1.5 | -1244.3 | -465.3 | -10.9 | 17.2 |
| Cell delay, relative | -30.6 % | -6.7 % | -0.9 % | -92.1 % | -50.8 % | -5.0 % | 7.8 % |
| Output slew, ps | -127.9 | -5.0 | -0.2 | -1370.8 | -480.1 | -4.6 | 7.3 |
| Output slew, relative | -45.3 % | -4.4 % | -0.2 % | -93.0 % | -61.1 % | -5.4 % | 11.0 % |

`env` is at most 0 everywhere, as it must be. The worst `ls` node errors are in the far corners of the tables, outside the region it is fitted on (the delay is up to 249 ns too high at one of them).

Model minus timer on the sizes of the netlist, in ps; the model has no solver here:

| Quantity | `env` p5 | `env` median | `env` p95 | `ls` p5 | `ls` median | `ls` p95 |
| --- | --- | --- | --- | --- | --- | --- |
| Cell stage, arrival at the output (29036 stages) | -144.4 | -13.2 | -1.3 | -76.8 | 0.4 | 71.6 |
| Cell stage, output slew | -111.9 | -9.3 | 0.0 | -115.1 | -3.9 | 10.7 |
| Wire stage, Elmore against the timer (69470 sinks) | -0.2 | 0.0 | 0.7 | -0.2 | 0.0 | 0.8 |
| Endpoint, arrival of the whole cone (2282) | -1728.0 | -665.7 | -212.3 | -851.1 | 450.2 | 964.8 |
| Endpoint, percent of the timer arrival | -46.6 | -12.2 | -7.0 | -35.5 | 7.7 | 14.3 |
| The 20 worst endpoints by the timer | -620.8 | -577.8 | -577.8 | 848.7 | 848.7 | 908.6 |

A cell stage is a cell with the arrivals and slews of the timer at its inputs, so it measures the cell model alone. An endpoint is the model's arrival through the whole cone, with the slews of the model itself, so a slew that is too low makes the next delay too low. The worst slack is -34.6 ps in the timer and -24.1 ps in the judge (OpenROAD); `env` gives +542.9 ps, `ls` -1053.5 ps. The rank correlation of the endpoint slacks below 1000 ps is 0.938 (`env`) and 0.876 (`ls`) against the timer and 0.943 and 0.879 against the judge. The wire model is within 1 ps of the timer at the 95th percentile.

`env` is a bound for the table sizes it is fitted on, and a bound that is 12 percent of the path delay (about 0.67 ns of 5.5 ns) below the timer at the median endpoint is a weak one: it places the slack of the worst endpoint 0.58 ns above the timer's. `ls` is 8 percent above at the median endpoint, with a wide spread; it is no bound.

## What would change it

- A larger cell model error than the endpoint figures above allow for the question asked: the net delay model work comes before conclusions from a bound.
- A bound that is tighter than the log-convex form allows would need a fit that is a minorant of the table in another form (a convex program that is not a geometric program, for example a table-based piecewise bound per arc), or a smaller domain (a cap of the slew domain at 300 ps lowered the median relative delay error over the library from 6.3 to 5.8 percent). The softmax form [@hoburg16] fits the tables closer than the maximum but is above it, so it is a candidate for the estimate only.
- Effective capacitance and slew degradation in the wire, if the stage figures show them to dominate.
