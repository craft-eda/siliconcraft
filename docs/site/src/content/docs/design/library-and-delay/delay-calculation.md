---
title: Delay calculation
---

## Decision

The timer reads cell delays from a packed library through one trait, `DelayCalc`, in one of three modes. The knob `timing.delay_calc` chooses the mode; the default is `estimate`.

| Mode | Cell delay and slew | Use |
|---|---|---|
| `estimate` | the fitted plane and slew line of the arc (see "Cell delay model"), with the gain clamped to the fit range | placement, synthesis and optimisation loops |
| `correlate` | the NLDM tables: bilinear inside, linear extrapolation outside | correlation and reports |
| `gain` | the fitted plane at the actual gain, unclamped; above the target gain `timing.gain_target` the plane at the target plus an ideal tree of the reference buffer | timing a netlist before buffering (the `gain` mode of the synthesis provider) |

### Packed library

`PackedLib::build(&LibSet)` copies the timing data of every cell into flat arrays:

- one `Vec<f64>` holds all table axes and values; a `TableRef` names the ranges of one table;
- cells in `LibCellId` order, and the arcs of one cell in `.sclib` order, so an arc position never changes;
- per pin: the input capacitance for a rising and a falling edge (the plain capacitance when the library gives no edge capacitance) and the thresholds, with the pin overrides applied;
- per arc: pins, kind, unateness, whether it has a `when` condition, the delay, output slew and constraint tables by edge, an index into the list of fits, the plain capacitance of the `from` pin and the fixed delay of a unit-delay library.

Arcs that share one table record or one fit in the library share one packed copy. Each arc keeps the fit and the tables of its own library, so a set with two threshold-voltage libraries needs no global choice.

`TIM0305` (error) is raised when a delay table has no transition table for the same edge; the reference requires them together [@liberty-rm, p. 329]. `TIM0306` (error) is raised when a table axis has a variable that its table kind does not allow [@liberty-rm, p. 67]: a delay or transition table takes the input transition and the output load, a constraint table the constrained and the related pin transition. Both name the cell, the arc and the table. A table that breaks the shape rules (axes finite and strictly increasing, `var_2` and `index_2` agreeing, the value count matching the axes, all values finite) is `TIM0001`, since a validated `LibSet` never has one. `TIM0304` (note) counts the arcs of each kind that M1a does not time: recovery and removal, minimum pulse width and non-sequential checks. They stay in the arc list.

### Admitted packed construction

`PackedBuildPlan::inspect(&LibSet, &Job)` borrows one immutable input and computes a fixed byte ledger without allocation. It shares the build census's library walk, including unused masters and per-arc upper counts of shared tables and fits. `materialize` asks a caller callback to reserve the complete peak before creating output. The returned `AdmittedPacked<G>` keeps that guard until its packed arrays, notes or failure diagnostic have been destroyed. It exposes immutable borrows and retains no library `Arc`.

The ledger covers five fresh vector backings, copied cell and pin names, both temporary pointer maps, seven possible note headers and their formatted count messages, and the largest possible error message. Each fresh backing is reserved once with a fallible operation; writes check their inspected limits. Name buffers use exact source lengths. Error locations use borrowed formatting, followed by a checked counting pass and one reserved message buffer. Diagnostic fields other than the message start empty. Cancellation before admission and allocation failures use fixed error records, so refusing memory does not allocate a diagnostic. A failure after admission keeps the same guard as successful output.

Vector reservation uses the pinned standard-library implementation [@rust-rawvec-layout]. The restricted fresh-map layout includes bucket payload, padding, control bytes and a control group [@hashbrown-017-layout]. It uses a source-backed upper bound over the supported control groups, independent of the application's target features [@hashbrown-017-groups]. The compiler and target gate and random-seed ownership are described in [Snapshot retained-size accounting](/design/platform/snapshot-accounting/). Existing standard-library containers remain the chosen maintained primitives; this constructor adds no collection dependency or packing algorithm.

This accounts for requested application heap layouts during packed construction and the returned ownership. Callback allocations, allocations a caller initiates through a borrowed `PackedLib`, allocator overhead, runtime state and operating-system storage are outside that ledger. In particular, `estimate_fallback_note` is a separate caller operation. `Timer` construction, its caches and positive bounded view timing have no certificate from this API. Cancellation checks retain the checked builder's stages and zero added work charges; allocation, map probes and bulk copies still have noninterruptible intervals and no negotiated deadline or visit stride.

The same-thread allocation probe measures the complete inspect, materialize, borrowed-output inspection and drop on `aarch64-apple-darwin` with the pinned compiler. Fixtures have two masters (one unused), four pins, 5008 UTF-8 name bytes, and one shared usable fit; the reserved fit capacity counts each arc. `elements` is the number of axis points and values in each of four tables per table record. Each window is valid and ends with zero live bytes.

| Arcs | Table records | Elements | Notes | Peak bound (bytes) | Measured peak (bytes) | Retained capacities (bytes) |
|---|---|---|---|---|---|---|
| 7 | shared | 1 | all seven kinds | 17620 | 12424 | 11048 |
| 29 | distinct | 3 | none | 41108 | 35912 | 25016 |
| 57 | distinct | 1 | none | 61940 | 56744 | 34968 |
| 113 | shared | 1 | none | 111028 | 105832 | 62296 |
| 1 | distinct | 4096 | none | 275612 | 270416 | 269720 |

The error-message allowance stays in the peak even on success. Note scratch deliberately reserves seven diagnostic headers even when no note is emitted: an empty library construction requests 1568 bytes, with a peak bound of 1581 bytes including cancellation text. Cancellation before admission and a refused admission request allocate zero packed bytes. The tests also measure late malformed-table failures and every fallible reservation site, and check that the guard releases credit only after success notes or a failure diagnostic have been freed.

### Table lookup (correlate)

Inside the axes the value is the bilinear interpolation of the four neighbouring points. Outside an axis the value follows the line through the two edge points of that axis; it is never clipped to the table. A one-point axis is flat along it, and a constant table returns its value. A grid point returns the stored value bit for bit. The meaning of an axis comes from `TableVar`, so a table with the load on the first axis and one with the slew on the first axis agree.

The Liberty User Guide Volume 1 [@liberty-ug1, p. 244] says, about the tables of the transition degradation, that a linear function "can be represented with four table points" because the interpolation and extrapolation mechanism is linear. We apply that linear rule to every table. The two-axis form (one axis after the other) and the edge-cell extension outside the grid are our reading of it. A result below zero, which an extrapolation can give, is not clamped (spec section 4); debug builds count such results (`negative_results`).

### Estimate

The gain is $h = C_{load} / C_{in}$, where `C_in` is the capacitance of the `from` pin (for an output pin see below), the value the fit was sampled with. The fit clips the slew to its range but not the gain, so the estimate clamps `h` to `[gain_lo, gain_hi]` before it evaluates both the delay plane and the slew line. This follows spec section 4; the error of the fit outside the sampled gain has not been measured. A query whose gain or slew lies outside the range is marked `clamped` in the result; the caller counts them and reports one `TIM0303` note with the count. The clock-to-output queries at the slew 0 of an ideal clock pin lie below the slew range by construction; they are counted apart in one `TIM0309` note, so `TIM0303` counts only the queries of real nets. A synthetic fit (`samples == 0`, the Bookshelf library) has no sampled range and is never clamped. The clamp stays because estimate mode serves what-if loops: there is no table fallback, no extrapolation and no early per-instance report of an overloaded driver, which optimisation repairs by upsizing, buffering or cloning. Only a driver that optimisation cannot bring into range is reported, by the optimisation loop. It would change if measurements show estimate decisions going wrong because of out-of-range gains. If the fit has no slew line, the transition table is read at the evaluated load.

The clamp also applies to the zero-load query of a driving cell: an input port with `set_driving_cell` gets the cell's delay at the port load minus its delay at load 0 (see [Timing graph](/design/timing/timing-graph/)), and in estimate mode gain 0 lies below the fit range, so the second delay is the fit at `gain_lo`, not at zero load, and the query counts in `TIM0303`. The incremental delay of estimate mode is therefore the difference between the port load and the lowest sampled load, not zero. The golden test `estimate_drive_cell_zero_load_is_the_lowest_sampled_gain` pins this.

An arc that has a delay table but no usable fit reads its tables in estimate mode, with extrapolation and no clamping. A fit needs at least one delay table and a gain unit `C_in` for the `from` pin: its capacitance, or, for a pin that only drives, the smallest positive input capacitance of the cell (`Master::gain_cap_ff`); an arc with a table for one output edge only has a fit for that edge. `PackedLib::estimate_fallback_note` gives one `TIM0302` note with the count and the first three arcs. `line_at_slew` is `None` for these arcs. An arc has no model for an output edge when its table and its fit for that edge are missing (an asynchronous clear arc with a `cell_fall` table only): `DelayCalc::arc` returns `None` in every mode and no value is invented.

### Arcs from an output pin

The Liberty Reference Manual allows an output pin as `related_pin` of a timing group and requires a `timing_sense` for it [@liberty-rm, p. 330]: "If related_pin is an output pin, you must define a timing_sense attribute for that pin." The ASAP7 SIMPLE cells `FAx1` and `HAxp5` have such groups from `CON` to `SN`. The library build stores them as arcs from the output pin (`LB0081`, `LB0082` without a `timing_sense`, which is then `non_unate`). Such a pin has no capacitance, so the gain `h` of the fit takes the smallest positive input capacitance of the cell as its unit; the unit is a convention, because the arc has no input of its own, and a cell with no such capacitance gets no fit (`LB0083`). The timer then times the arcs like any other arc, in the fit in estimate and gain mode and from the tables in correlate mode, and the arrival at `SN` also follows `CON`. OpenSTA drops these groups with its warning 1212 (timing group from an output port), so its delay at `SN` follows the direct arcs only.

### Gain

Gain mode times a netlist as if buffering had already run: the stage gain is held at a target and delay no longer depends on unbuffered fanout [@otten98; @hu03]. An arc whose gain $H = C_{load} / C_{in}$ is at most the target `h` (`timing.gain_target`, default 4, the fanout-of-4 point [@sutherland99]) has the fitted plane at `H`, without the clamp of estimate mode, and the slew line at `H`. Above the target the driver drives the root of an ideal buffer tree at gain `h`: its delay is the plane at `h`, plus `k - 1` stages of the reference buffer, where `k` is the smallest whole number with $h^k \ge H$; the output slew is the slew of one buffer stage. A stage is the reference buffer's plane and slew line at gain `h` and the reference slew of its library, the larger over its arcs. With `C_in` the input capacitance of the tree root, which the driver loads at gain `h`, `k - 1` is the $\lceil \log_h (C / C_{in}) \rceil$ stages of logical effort [@sutherland99]. The reference buffer is the buffer of the smallest area that is not marked dont_use, ties by name, named in the note `TIM0307`; a buffer is a core cell with one signal input, one output whose function is that input and a positive-unate arc between them. A library set without one is `TIM0308`. The knobs have no string type, so no knob names another buffer. An arc without a fit reads its tables as in estimate mode (`TIM0302`); constraint arcs read their tables. Gain mode never counts `TIM0303`.

`PackedLib::line_at_slew` returns the logical-effort line $d = p + g\,h$ of an arc at a fixed input slew, for sizing loops.

### Arc semantics

- A positive-unate arc maps rise to rise and fall to fall, a negative-unate arc maps rise to fall and fall to rise, and a non-unate arc maps each input edge to both output edges (`out_edges`).
- The input slew of an evaluation is the slew of the input edge that causes the output edge.
- All `when` arcs between the same two pins apply, because there is no case analysis. Late takes the larger delay and slew, early the smaller (`merge`). The same rule merges the slews of the arcs that meet at one pin.
- A check arc (setup, hold) reads its constraint table by the edge of the constrained pin: the constrained-pin transition axis takes the data slew and the related-pin transition axis takes the clock slew. Both modes read the table, since constraints are not fitted.
- A unit-delay library gives its delay and slew 0 in both modes.
- The load passed to an arc is the total capacitance for the lumped driver model; the effective capacitance replaces it for the Ceff model. The pin part of the load is the sum of the sink pin capacitances for the edge at the sinks, added in sink order (`pin_load_ff`). Wire capacitance is never part of a pin capacitance.
- There is no derating argument in M1a.

### Wire model and driver model

`timing.wire` is `none` (no wire: the load is the pin capacitances) or `steiner` (a Steiner tree with unit RC; it needs the fact `placed`, `TIM0404`, and every pin of a net located, `TIM0401`). `timing.net_model` is `lumped` (the driver sees the total capacitance) or `ceff` (the default).

- **Unit RC** (`UnitRc::from_layers`): the arithmetic mean of the resistance and of the capacitance per micron of the horizontal routing layers, and of the vertical ones, over the routing layers in use: those from the lowest to the highest layer named by `wire.signal_layer_range` (two layer names of the technology LEF), or every routing layer when it is unset. Nets whose driver is in the clock network (the members that carry data, behind a generated clock on a register output) use the layers of `wire.clock_layer_range` instead (unset, the default, takes the signal estimate). A range of another number of names is `TIM0415`, a name that is no routing layer `TIM0416`, a lowest layer above the highest `TIM0417`. Instead of a layer average, a kind of net can have an explicit RC: `wire.signal_r_kohm_per_um` with `wire.signal_c_ff_per_um`, and `wire.clock_r_kohm_per_um` with `wire.clock_c_ff_per_um` (-1 is unset, any other negative value is `TIM0414`); it is the same in both directions, needs no layer RC, and excludes a layer range of the same kind (`TIM0418`; `TIM0413` for one of a pair). The layer values come from the technology LEF or from the `lib.build` parameter `layer_rc`, see "Library identity and caching". A layer in use with no resistance, no capacitance or no horizontal or vertical direction is `TIM0403` and names the layer; no layer of one direction among those in use is `TIM0408`. Vias are ignored. `wire.signal_layer_range` is `proposed`: the correlation compares with references that get the same unit RC, so extraction from routed geometry sets it.
- **RC tree** (`RcTree::build`): an edge of length `L` has `R = r L` and `C = c L`; the horizontal and the vertical part of an edge use their own unit RC. Nodes are numbered in preorder, so a parent comes before its children and all sums run in node order. The pin capacitance is the edge capacitance of the driver's output edge (`pin_caps_ff`); wire capacitance is added once and is never part of a pin capacitance. The Elmore delay puts half of an edge's capacitance at each end; that is exact for the first moment of a uniform line, which is all the Elmore delay uses. The pi model uses each edge as a distributed segment.
- **Elmore delay** (`elmore`): $T_i = \sum_k R_{ki} C_k$, in two passes (downstream capacitance in reverse preorder, then $T_i = T_{parent} + R_i\, C_{down}(i)$). O'Brien and Savarino define it as the first moment of the impulse response [@os89, eq. 2 and 3, p. 395]; Rubinstein, Penfield and Horowitz give the tree sum and its computation [@rph83].
- **Pi model** (`pi_model`): the first three terms of the driving-point admittance, propagated from the leaves by the rules of O'Brien and Savarino (lumped pin capacitor [@os89, eq. 19 to 21, p. 399]; uniform distributed RC segment [@os89, eq. 25 to 27, p. 399]; parallel branches [@os89, eq. 30 to 32, p. 400]) and matched by [@os89, eq. 14 to 16, p. 397]. A single uniform edge gives `C1 = 5/6 C`, `C2 = 1/6 C`, `R = 12/25 R` ([@os89, eq. 36 to 38, p. 400]; tested). A tree with no resistance is purely capacitive. A pi with a negative or non-finite element is not used: the net is timed as lumped capacitance and the run reports `TIM0405` with the count and the first nets.
- **Effective capacitance** (`ceff`): the method of Dartu, Menezes and Pileggi [@dmp96, eq. 12 to 17, pp. 547 to 548]; the root of eq. 12 lies in $(C_2, C_1 + C_2)$ (Fig. 10, p. 549).
  - Cases. DMP [@dmp96] solves eq. 12 for a pi load; the other two cases are the degenerate pi of that equation, and their thresholds are the behaviour of OpenSTA (credited as a behavioural reference only; no code, names or text are taken). Capacitive: the load is one capacitor, so eq. 12 holds at $C_{eff} = C_1 + C_2$; chosen when the driver resistance is not positive, $R < 10^{-3}\, R_d$, `C1 = 0` or $C_1 < 10^{-3}\, C_2$. Single pole: when $C_2 < 10^{-3}\, C_1$ the circuit is `C1` behind $R_d + R$, one pole; the same solve runs with the one-pole current, so the resistance shields `C1`. Full pi otherwise.
  - Solve. For a given `Ceff` the ramp (`t0`, `dt`) is the root of eq. 11 (12 Newton steps from the guess of eq. 17, then a check of the residual against `1e-6` of the swing; `proposed`, not measured); eq. 12 first line is then a function of `Ceff` alone, solved on $[C_2, C_1 + C_2]$ from $C_1 + C_2$ (eq. 16) by exactly `timing.ceff_iterations` safeguarded steps, with no early exit, so the result never depends on an earlier solve. A step is a secant step when it stays inside the bracket and reduces the residual, a bisection step otherwise, and the bracket shrinks by the sign of the residual. The driver delay and slew are the table at the final `Ceff`; the `clamped` flag of that table result is carried for `TIM0303`.
  - Not converged. After the steps the best iterate (the smallest residual, the earlier one on a tie) is taken and its residual (a charge in fF) is compared with `1e-3` of the total capacitance; this tolerance, the `1e-9` below which a residual is a root and the 12 inner steps are `proposed`, not measured ([@dmp96, p. 548] gives 0.1 percent for its Newton iterate, a different quantity). A bracket with no sign change, or a residual above the tolerance, gives the best iterate and the note `TIM0409` with the residual. An inner solve of the ramp that ends above its bound also gives `TIM0409`, with the total capacitance. A value that is not finite, or a singular Jacobian of the inner solve, gives the total capacitance and `TIM0406`; a table with no value at a load of the solve gives the total capacitance and `TIM0410`.
  - The tables give a delay and a slew between the slew thresholds, not the 20 and 50 percent times of eq. 6. The gate waveform is taken as linear through the thresholds (the 20 percent point of eq. 11 for thresholds of 20, 50 and 80 percent), and the time it takes between the slew thresholds is `slew * derate`. A falling edge counts the fraction of the swing already made.
  - `Rd` is eq. 22 of Section IV-B (p. 549), which makes it a function of the load: the exponential tail of the table at the total load of the net, with the upper slew threshold in place of the 90 percent point. It is fixed during the solve. Section IV-A (one `Rd` per gate, at the largest load) is not used.
  - The average pi current of eq. 13 is derived from the circuit by partial fractions (tests check it against eq. 14 as `R` goes to 0 and against a numerical integration).
- **Sink delay and slew** (`sink_ceff`, `sink_lumped`): the wire delay is the Elmore delay in the sense of a one-pole response. With `ceff` the driver waveform (a saturated ramp that crosses the output threshold of the driver at the driver delay and takes `slew * derate` between the slew thresholds of the driver) goes through a pole with the sink's Elmore delay as time constant; the delay is the crossing of the input threshold of the sink pin minus the driver's crossing, the slew is the time between the slew thresholds of the sink pin divided by the slew derate and never below the driver slew. An Elmore delay below `1e-3` of the driver slew gives wire delay = Elmore delay and the driver slew. With `lumped` the slew is the driver slew plus $T \ln\frac{1 - v_l}{1 - v_h}$ and the delay is $T \ln\frac{1}{1 - v_{th}}$, with `v` the fraction of the swing made and `vth` the input threshold of the sink pin. A crossing that is not finite gives the Elmore delay, the driver slew and `TIM0407`.
- **No quiet fallbacks.** Each substitution has its own note code, counted per run in a `FallbackLog` (`TIM0405` pi model, `TIM0406` Ceff value not finite or singular, `TIM0407` sink waveform, `TIM0409` Ceff solve not converged, `TIM0410` no table value at a load of the solve; the first three nets are named, with the residual for `TIM0409`). The case choice is not a fallback: it is a rule of the model.
- **Cache** (`NetCache`): the tree, the RC tree and pi model by the edge at the sinks (pin capacitances differ between a rising and a falling sink), the driver model by `[el][rf]` and the sink delay and slew by `[el][rf]`; written only by the net's driver vertex and dropped when the net is dirty.

### Why the fit clamps and the tables extrapolate

The fit has a measured error only on the region it was sampled on (gains 0.5 to 4.25, slews 0.25x to 8x the reference slew; see "Cell delay model"). The slew is clipped to the range by the fit itself; on sky130 the median error at 16x the reference slew is 47.7 ps. The gain is clamped because spec section 4 says so; on the pinned Ibex design the clamp makes `estimate` optimistic by a median of 674 ps (see "Measurement: the pinned designs"). A table is the reference data of the correlation. Clipping its input at the edge would give a constant delay where the table still has a slope, and the correlation would then measure the clip instead of the model. The linear continuation of the edge cell keeps the slope of the table. The one exception is a slew below 0, which every mode sets to 0 (`delay::finish`): a slew is the time between two thresholds of one edge and has no negative value, and the continuation of a transition table far beyond its last load gives one. On `snitch_cluster.minimal` of the PULP corpus (area-only netlist, no wires) a `clkinv_1` driving 432 sinks behind a 556 ns input slew got a slew of -512 ns, and the stages behind it a delay of -145 ns together; OpenSTA, which gives 0 there, and our timer with the 0 agree on that path. The delay is kept as the line gives it.

## Evidence

Sources: the Elmore delay and the pi model [@os89]; the effective capacitance [@dmp96]; the tree sum for the Elmore delay [@rph83]; OpenSTA (GPL-3.0), read for the behaviour of the case choice and of the sink slew only; the linear interpolation and extrapolation of the transition degradation tables [@liberty-ug1, p. 244]; the variables of delay and constraint tables [@liberty-rm, p. 67] and the pairs of delay and transition tables [@liberty-rm, p. 329]; the gain-normalised form of the fit [@sutherland99].

Measured on sky130 `sky130_fd_sc_hd`, corner `tt_025C_1v80` (437 cells, 1363 arcs with delay tables):

- At every grid point of 20 combinational arcs, both rise and fall, `lookup` and the correlate calculator return the stored delay bit for bit (test `sky130_correlate_equals_table_at_grid_points`).
- Every arc with a delay table has a fit, so `TIM0302` is not reported (count 0). The 42 asynchronous clear and preset arcs have a table for one output edge only and a fit for that edge only.
- The library has 29 + 15 recovery arcs, 29 + 15 removal arcs, 12 + 12 non-sequential arcs and 113 minimum pulse width arcs, which give seven `TIM0304` notes.

The `timing.delay_calc` knob is `proposed`. The default `estimate` is the mode the spec names for placement and optimisation loops; its error on the pinned designs is measured below and is large, from the gain clamp.

### Measurement: the pinned designs

`cargo xtask bench timing-correlate` (see [Timing correlation references](/design/timing/timing-correlation/) for the inputs, the flow and the full results) times the placed pinned designs, `ibex-small` (2481 correlation endpoints) and `cdc-fifo-gray` (108), with `sc` and OpenSTA. The table gives the median absolute error of the late slack at the correlation endpoints against OpenSTA, in ps; after placement OpenSTA reads our SPEF, so both see the same wires. A knob is changed with `--set NAME=VALUE`.

| Setting | `ibex-small` | `cdc-fifo-gray` |
|---|---|---|
| before placement, `correlate`, `lumped`, `timing.wire = none` (against OpenSTA without parasitics) | 0.0007 (max 0.0042) | 0.0000 (max 0.0008) |
| before placement, `estimate` (against OpenSTA without parasitics) | 674.42 | 416.83 |
| placed, `correlate`, `ceff` (the defaults) | 185.77 | 6.38 |
| placed, `correlate`, `lumped` | 354.83 | 19.52 |
| placed, `estimate`, `ceff` | 3594.87 | 607.07 |
| placed, `timing.wire = none` against OpenSTA with the wires | 3931.5 | 263.4 |

- `timing.delay_calc`: `estimate` is optimistic on both designs, by a median of 674 ps on Ibex before placement and 3.6 ns after. The cause is the gain clamp: estimate mode clamps the gain to the fit range, so a driver outside it (an unsized, overloaded gate) is optimistic; optimisation is what brings such drivers back in range. The Ibex netlist has unbuffered nets of up to 84 sinks (a `nor2_1` driving 285 fF, gain about 119 against a fit sampled to 4.25), where the clamped estimate gives 209 ps and the table 3546 ps. `TIM0303` counts the clamped queries, the clock-to-output queries at ideal clock pins excluded (`TIM0309`). With the gain left unclamped (an experiment, not this code) the Ibex error is a median of 54.7 ps (pessimistic) before placement and 193.8 ps after; estimate mode keeps the clamp, and the limits of the correlation hold its numbers against regression. `correlate` matches OpenSTA before placement at every endpoint within 0.0042 ps.
- `timing.net_model`: `ceff` is closer to OpenSTA than `lumped` on both designs (185.77 against 354.83 ps on Ibex, 6.38 against 19.52 ps on the FIFO), on opposite sides: `ceff` is optimistic, `lumped` pessimistic. The rest of the `ceff` error on Ibex is the driver slew: the driver slew is the table at the final `Ceff`, and on the worst endpoint a `clkbuf_1` driving 47.5 fF gets a slew of 355 ps where OpenSTA has 552 ps (delay 296 against 334 ps). By wire length (the table below), the median absolute error of a stage with `ceff` is at most 1.5 ps up to 100 um and grows on longer nets, where `ceff` is fast and `lumped` slow by about the same amount; `lumped` is slow at every length.
- `timing.wire`: without wires the placed Ibex is off by a median of 3.9 ns (the FIFO by 263.4 ps), so `none` is for timing before placement only.
- `wire.signal_layer_range`: all layers (unset, the default) give horizontal 0.000356 kOhm and 0.0861 fF per um, vertical 0.0254 kOhm and 0.0805 fF per um; the lowest three layers (`li1` to `met2`) give 0.000893 and 0.0847, 0.0381 and 0.0828. OpenSTA reads the same wires and OpenROAD gets the same unit RC, so the correlation cannot tell which layers the routes will use; that needs extraction from routed geometry. The knob stays `proposed`.

Stage delay error by the wire length of the stage's net, `sc` minus OpenSTA, both on our SPEF, in ps: the median error and the median absolute error. A stage is a cell input pin, its output pin and the next pin of the worst path of an endpoint (the cell arc and the wire to that sink), compared where both tools have the same stage on the path of the same endpoint, each with its own input slew; length is the wire capacitance over the mean unit capacitance. `OpenSTA` is its median stage delay.

| Design | Length (um) | Stages | OpenSTA | `ceff` | `lumped` |
|---|---|---|---|---|---|
| `ibex-small` | 0 to 10 | 13391 | 141.57 | 0.65 / 0.96 | 2.23 / 2.23 |
| `ibex-small` | 10 to 30 | 17293 | 210.39 | 0.59 / 0.88 | 2.03 / 2.03 |
| `ibex-small` | 30 to 100 | 19488 | 302.27 | 0.07 / 1.50 | 3.34 / 3.34 |
| `ibex-small` | 100 to 300 | 23924 | 533.61 | -8.50 / 8.50 | 11.69 / 11.69 |
| `ibex-small` | 300 and up | 8451 | 640.06 | -15.88 / 15.88 | 22.45 / 22.45 |
| `cdc-fifo-gray` | 0 to 10 | 252 | 168.46 | 0.43 / 0.43 | 1.04 / 1.04 |
| `cdc-fifo-gray` | 10 to 30 | 184 | 323.94 | -0.43 / 0.46 | 2.51 / 2.51 |
| `cdc-fifo-gray` | 30 to 100 | 158 | 239.57 | -0.12 / 0.86 | 2.44 / 2.44 |
| `cdc-fifo-gray` | 100 to 300 | 78 | 702.81 | -7.02 / 7.02 | 7.70 / 7.70 |

The FIFO has no net of 300 um or more.

### Estimate mode: test cases

The tests of `tests/it/estimate.rs` (sky130, and a hand library of a macro and a non-unate cell built from Liberty and LEF text) check that the timer gives the shared fit the inputs the test works out (loads, input slews, arrivals, edges), bit for bit.

- Fit formula: on every fitted sky130 arc edge the estimate is $a + b\,h + (c\,s + e \ln s)$ and the slew $f + g\,h$, written out from the coefficients with the gain clamped and the slew clipped to the fit range, bit for bit. The non-unate arc of the hand library, whose tables are linear, has the coefficients of its tables.

- Resize: resizing a cell in place (`inv_1` to `inv_2` to `inv_4`, then `Timer::sync`) gives the fit of the new cell at its own load, a faster cell and a slower driver, whose load is the input capacitance of the new cell for each edge.
- Long nets: on a Steiner wire the sink slew grows with the length and stays at or above the driver slew. With `lumped` the wire adds to the slew from 100 um on. With `ceff` the sink slew is the driver slew on a short net (bit for bit at 100 um with the mean unit RC of all layers): a ramp through a pole whose time constant is small against the ramp keeps its slope. It adds 2.4 ps at 1 mm on a `buf_2` net, and more than 20 ps on a vertical net of 300 um on the layers `li1` to `met1` (`wire.signal_layer_range`), whose vertical layer is the resistive local interconnect. Without wires the sink has the driver slew.
- Ports, macro pins and high fanout: an output port of 2000 fF, an input port with a driving cell, the clock and data pins of a macro and a net of 1200 sinks (a second one of 1000 behind a driving cell) give finite arrivals and slews for both edges at every pin off the ideal clock network, finite slacks, and at every sink a slew at or above the driver slew. A driver beyond its fit range gives the fit at `gain_hi`, below the table delay (optimistic), and the queries count in `TIM0303`: on the macro design 4 for its data pin behind a `buf_1`, none with a `buf_8`; the 4 queries of its clock-to-output arc at the ideal clock pin count in `TIM0309`. A clock-to-output arc whose load is above the gain range counts in `TIM0303` only.
- Wire load: before placement two nets with the same sinks give the same load and delay whatever their length; once placed the load is the pin capacitance plus the wire capacitance, larger on the longer net, and the driver delay is the fit at that load (with `lumped`; `ceff` sees the wire too).
- Non-unate arcs: each input edge of a non-unate arc gives both output edges, each output edge sees the capacitance of the sinks for its own edge, and the gain divides by the plain capacitance of the `from` pin, the value the fit was sampled with, not its rise or fall capacitance. A clock-to-output arc gives both output edges from the rising clock.
- Rise and fall: through a chain of inverters and a buffer from a port whose edges arrive at different times with different slews, every pin has the arrival and slew of its own edge, by hand from the fits.
- Mixed threshold voltages: a set of a library and a slower flavour of it (tables and fits 1.5 times) times each cell with the fit of its own library; a set whose slow library borrowed the fast fits fails the same check.
- Out of range: a gain above or below the range, or an input slew above it, counts four queries (two analysis kinds, two input edges) in `TIM0303`; queries in range count none; correlate mode never reports it. A resize in place (`set_master`, then `Timer::sync`) that brings the gain into range takes the count from 4 to 0, and the resize back to 4.
- Incremental and threads: after 40 edits of a fixed seed estimate mode reads what a fresh timer reads, with and without wires (`estimate_incremental_equals_full_after_edits`), and 30 local edits with Steiner wires and Ceff give the same bits at 1, 8 and 16 threads (`estimate_incremental_bit_identical_1_8_16`). The full update is covered by `full_update_bit_identical_1_8_16`.

With an ideal clock the clock pin has slew 0, below the slew range of every fit, so every clock-to-output query of estimate mode is clipped to `slew_lo` and counts in `TIM0309` (four per register), unless the load is above the gain range of the fit: that query is an overload and counts in `TIM0303`.

### Estimate mode: correlation with the tables

Test `estimate_correlation_holds` (and the ignored `report_estimate_correlation`, which prints the table) compares estimate mode with the table lookup on sky130 at its one corner, `tt_025C_1v80`. The tolerance is 5 ps or 5 percent of the table value, whichever is larger; it is `proposed`. The test holds the counts within tolerance at the measured values below minus a margin of 5 (arc edges, grid points or endpoint arrivals). The floors guard against a regression; they are not a requirement on the model. The random placement is reported only.

Arcs: every fitted arc edge on a grid inside its fit range, 31 gains from `gain_lo` to `gain_hi` by 13 slews log-spaced from `slew_lo` to `slew_hi`. 1960 of 2684 arc edges (73.0 percent) are within tolerance at every grid point, and 1037872 of 1081652 grid points (95.9 percent) are.

Paths: the late arrival of each endpoint and edge of a netlist of 3000 cells (inverters, buffers and gates of drive 1 to 4, one cell in ten a flop), estimate with the Ceff model against correlate with the Ceff model. In the "pin load in range" netlists every driver has a pin load inside its gain range (the sinks are chosen to keep it there, an output port tops a light net up; with local placement 3 fF are left for the wire); "placed locally" puts each cell within 15 um of the driver of its first input and the drivers of its other inputs within 30 um, "at random" anywhere in a square of 400 um, where the wire load takes many drivers beyond their range. The other netlist allows up to three sinks of any capacitance per net.

| Netlist | Within tolerance | Median error (ps) | Median table arrival (ps) | `TIM0303` |
|---|---|---|---|---|
| pin load in range, before placement | 1830 of 1878 (97.4 percent) | +60.29 | 9924.80 | 0 |
| pin load in range, placed locally | 1820 of 1878 (96.9 percent) | +17.70 | 11656.35 | 318 |
| pin load in range, placed at random (not held) | 137 of 2078 (6.6 percent) | -16579.79 | 37973.06 | 15103 |
| any load, before placement | 1577 of 1802 (87.5 percent) | -142.55 | 6393.10 | 3400 |

The clock-to-output queries of its 300 flops (1200) are counted in `TIM0309`, not in the table. Where the drivers stay in their gain range the estimate is within tolerance at about 97 percent of the endpoints and slightly pessimistic. Long random wires overload the drivers, whose gain is then clamped, and the estimate is optimistic by a median of 16.6 ns: the same effect as on the pinned designs above.

### Measurement: `timing.ceff_iterations`

Test `measure_ceff_iterations` (`tests/it/ceff_measure.rs`, ignored, needs `nix develop`). The nets are random: 4000 nets of 1 to 12 sinks, pins uniform in a square whose side is log-uniform from 20 to 2000 um (seed 20261027), a Steiner tree from the timer's builder, the unit RC of the three lowest routing layers (`wire.signal_layer_range` from `li1` to `met2`) of the `sky130_fd_sc_hd` technology file (horizontal 0.00089 kOhm and 0.085 fF per um, vertical 0.038 kOhm and 0.083 fF per um), drivers from 13 sky130 buffers, inverters and gates, sinks from 6 small cells, input slews 10 to 200 ps, both output edges, correlate mode. Nets whose total capacitance is above the maximum capacitance of the driver pin are skipped (680 of the 8000 net and edge cases). Of the rest, 7316 reach the full pi case; all 7316 solves of 100 steps converged (none with `TIM0406` or `TIM0409`), so each count of 1 to 16 steps is compared with a converged root (error of the driver delay in ps):

| steps | median | 99th percentile | max | share above 0.01 ps | flagged `TIM0409` |
|---|---|---|---|---|---|
| 1 | 1.7 | 150 | 442 | 99.4 percent | 6495 |
| 2 | 0.14 | 29 | 158 | 79.4 percent | 2665 |
| 4 | 6.5e-7 | 0.42 | 31 | 7.4 percent | 17 |
| 5 | 0 | 5.7e-3 | 6.8 | 0.8 percent | 3 |
| 6 | 0 | 4.6e-6 | 0.42 | 0.08 percent | 0 |
| 8 | 0 | 0 | 1.8e-5 | 0 | 0 |

The default 8 is `proposed`: on these nets every solve is within 2e-5 ps of the root at 8 steps and none is flagged. The nets are random and driven by library cells within their maximum capacitance, not placed. On the placed pinned designs (14173 Ibex nets and 318 FIFO nets with wires, see "Measurement: the pinned designs") no solve reports `TIM0409` at 8 steps. The default stays `proposed`: no placed run compares the counts with a converged root.

## Revisit when

- a placed design shows slow solves at 8 steps that matter, or the correlation shows Elmore or the pi model is too coarse (on the pinned designs the wire model differs from OpenROAD's much less than the delay calculation from OpenSTA's) (D2M, or a distributed model, would then be added behind the switch);
- the `Rd` fixed during the solve (eq. 22 at the total load) loses to an update with `Ceff` on the sink slews;
- the driver slew under `ceff` is taken from the Thevenin ramp into the pi load instead of the table at `Ceff`, which the Ibex correlation points to;
- the correlation shows a default other than `estimate` is better for the optimisation loops;
- extrapolation far beyond a table shows errors that a clip or a quadratic continuation avoids, or negative results (`negative_results`, delays and slews) turn out to be frequent;
- a sizing loop needs gains beyond the fit range;
- a netlist whose drivers stay in their gain range correlates below the shares of "Estimate mode: correlation with the tables";
- derating or case analysis changes the merge of `when` arcs.
