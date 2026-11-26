---
title: Sizing bound model
---

## Decision

The sizing bound is claimed in one delay model, built from the fitted Liberty lines of each cell, and nowhere else. It is not a bound on the sign-off timer or on silicon. The distance from the model to our timer and to the judge is printed beside every number the model gives, by `bench timing-correlate --placed DIR --bound`.

The crate `sc-size` holds the model. It takes library masters and a plain `Network` (cells, pins, nets with the RC tree of their wire) and takes no timer and no design. `sc_app::size_input::read_size_input` builds the `Network` from a checkpoint with the timer of the repair steps (`correlate`, Steiner wires, the kit RC of the run).

### Size coordinate

All cells vary in size, flops and buffers included. The sizes of a cell family (`sc_buffer::Sizes`, with the `synth.dont_use` of the run) get one coordinate: `x_i = C_ref,i / C_ref,min`, with `C_ref` the capacitance of the first input pin that has one and `C_ref,min` the least over the family. The least capacitance, not the least area, is `x = 1`.

### Delay model

The fitted lines are the logical effort line `d = p + g h` with slew terms [@sutherland99]: `d = a + b h + c s + e ln s` with `h = C_load / C_in` and `s` the input slew, and the output slew `s_out = f + g h + k s`. Treating sizes as continuous with a delay that is posynomial in them is the method of TILOS [@fishburn85] and of [@boyd05].

The model has two sets of coefficients per group, pin and arc, in `sc_size::Group`:

- `env`, the optimistic envelope, is the one a bound uses. Each coefficient is a minimum over the discrete sizes, so at every size `env` is at most that size's fitted delay, output slew, pin capacitance and area, for every input slew of the domain: pin capacitance `c_pin x` with `c_pin = min_i C_pin,i / x_i`; load term `r C_load / x` with `r = min_i b_i x_i / C_in,arc,i` (the same form for the load term of the output slew); area `a x` with `a = min_i area_i / x_i`.
- `ls`, the least squares model of the same form, is a continuous optimum and is never called a bound.

The part of the delay that depends on the input slew, `phi_i(s) = a_i + c_i s + e_i ln s`, is bounded from below on the domain `[s_lo, s_hi]` in two ways, and the model takes the larger: `M0`, its least value over the domain and the sizes (an end or the stationary point), and `M1`, one nondecreasing affine minorant. `M1` is, per size, the chord for `e > 0` (the line is concave), a tangent at the geometric middle of the domain for `e < 0` (convex) and the line itself for `e = 0`; a piece with a negative slope is replaced by its least value. Over the sizes `M1` is the chord through the minimum of the pieces at both ends: the minimum of affine functions is concave, so the chord lies below it. `s_lo` is the lowest sampled slew of the fits, `s_hi` the smaller of the transition limit of the input pin (the library default for a pin without one) and the highest sampled slew; the model clamps the slew to the domain. A fit whose slew part falls at an end of its sampled range (`LB0034` fits) is refused with `SIZ0009`: each size clips the slew to its own range, and the minorants assume a nondecreasing part.

A fit that has no bound in this form has its own code and the group has none: `SIZ0001` (negative load slope of the delay), `SIZ0002` (of the output slew), `SIZ0007` (negative input slew term of the output slew), `SIZ0003` (no transition limit), `SIZ0004` (the cells of a group differ in arcs or fits, or the domain is empty), `SIZ0006` (no reference pin, no output slew fit), `SIZ0008` (missing library data), `SIZ0009` (a delay that falls in the slew). The reader then takes the cell as a group of its own and counts the fall back; a cell that fails alone is left out and counted.

### Wire, load and clocks

The wire is the Elmore delay of the Steiner tree of the timer (`Timer::net_parasitics`) with the sink pin capacitances at their nodes. The driver sees the total capacitance, and the slew is not degraded by the wire. Both are optimistic against the timer, which uses an effective capacitance and a sink waveform; they are part of the measured model error. Clocks are ideal with no latency: an arc of a clock edge launches at time 0 with slew 0.

## Evidence

`bench timing-correlate --placed DIR --bound` on one `ibex.minimal` run of `bench corpus pnr --front-at 8000 --keep-steps uniquify,remap,repair` (sky130; the run reached 8024 ps against its target of 8000 ps). The netlist of `front_grt` has 14241 cells (13968 in a group of several sizes, flops included; 273 with one size only: 217 `a222oi_1`, 56 clock gates), 78 size groups, 14829 nets and 2282 endpoints. Model minus timer, in ps, on the sizes of the netlist; the model has no solver here:

| Quantity | `env` p5 | `env` median | `env` p95 | `ls` p5 | `ls` median | `ls` p95 |
| --- | --- | --- | --- | --- | --- | --- |
| Cell stage, arrival at the output (29036 stages) | -113.7 | -19.4 | -0.6 | -22.0 | 6.1 | 128.5 |
| Cell stage, output slew | -139.2 | -16.4 | 1.3 | -70.9 | -1.6 | 45.7 |
| Wire stage, Elmore against the timer (69470 sinks) | -0.2 | 0.0 | 0.7 | -0.2 | 0.0 | 0.8 |
| Endpoint, arrival of the whole cone (2282) | -2065.9 | -1409.5 | -60.6 | -42.5 | 2186.6 | 2715.1 |

A cell stage is a cell with the arrivals and slews of the timer at its inputs, so it measures the cell model alone. An endpoint is the model's arrival through the whole cone. The stage errors are tens of picoseconds, and the endpoint errors add up along a path to a large part of the period: `env` is 1.4 ns below the timer at the median endpoint, `ls` 2.2 ns above. The rank correlation of the endpoint slacks below 1000 ps is 0.891 (`env`) and 0.875 (`ls`) against the timer and 0.884 and 0.880 against the judge (OpenROAD). The wire model is within 1 ps of the timer at the 95th percentile.

## What would change it

- A larger cell model error than the endpoint figures above allow for the question asked: the net delay model work comes before conclusions from a bound.
- A model that is tighter at the cell stage (sizes taken per arc from the nearest size, a per-load envelope) would replace the minima of `env`. They are loose because each coefficient is its own minimum.
- Effective capacitance and slew degradation in the wire, if the stage figures show them to dominate.
