# sc-size

## Purpose

Layer 2, see `xtask/layers.toml`. Owns the sizing bound model: a delay model of a placed netlist built from the NLDM tables of the library (per arc and edge, one fit over all sizes of the cell family, the size of every cell a continuous coordinate) and the timing of a netlist in that model. Plain data in, plain data out: it takes masters (`craft_db::library::Master`) and a `Network` that the caller builds from a timer and its wire trees, and it takes no timer, no design and no transaction. `bench timing-correlate --placed DIR --bound` (`xtask-stack/src/timing/bound.rs`) prints the model against the tables, the timer and the judge.

- Depends on `craft-api` (diagnostics), `craft-db` (library masters) and `libm`. No timer, no engine.
- Codes use the prefix `SIZ`, in `CODES`. One meaning each: `SIZ0003` a pin with no transition limit, `SIZ0004` cells of a group whose arcs differ, or an empty slew domain, `SIZ0005` a timing loop in the network, `SIZ0006` a group with no reference pin or an arc with no output slew table, `SIZ0008` missing library data (area, capacitance, an empty group), `SIZ0010` a table the model cannot read, `SIZ0011` a fit that did not finish. Each means "no model" for the group or the network it names; none is silently replaced. `SIZ0001`, `SIZ0002`, `SIZ0007` and `SIZ0009` are retired with the fitted lines and never reused.
- `fit.rs`: the tables as `Grid` (bilinear lookup), the samples, the max-monomial `Pieces` (`ln(v + o) = max_k (w_k . (1, ln s, ln c, ln x))`, `w_k` slew and load coefficients at least 0), `fit_ls` (least squares, partition refinement of Magnani and Boyd), `fit_min` (every piece the linear program of `lp.rs` that maximises its heights below all samples, the assignment refined the same way), `minorant_of` and `estimate_of`.
- `lp.rs`: the small dense simplex that `fit_min` uses (a few variables, many rows; Bland's rule).
- `group.rs`: `Group` (the discrete sizes of one cell family as a size coordinate `x_i = C_ref,i / C_ref,min`, the `env` and `ls` fits per arc and edge for the delay and the output slew, the pin capacitance and area coefficients, `table_err`: the error of both models at the nodes of every table). `env` is a minorant: at every table node and between the nodes, for every size, delay and output slew are at most the table's. `ls` is the least squares estimate of the same form and is never a bound.
- `network.rs`: `Network` (cells, pins, nets with their RC trees, source arrivals), the Elmore loads and delays, the timing of a network in a model for given sizes, and the stage evaluations the bench compares with the timer.

## Invariants

- The model of an arc edge is per arc, with the size as a variable of the fit and not one fit per size: the solver needs a continuous size, and a per-size fit does not interpolate between sizes. The fit is on the logarithms of slew, load and size (convex), as the geometric programming form needs.
- `env` is a minorant of the bilinear interpolation of each size's table on the slew domain `[s_lo, s_hi]` (loads up to `c_hi`). Each piece is a linear program over the samples of two steps per table cell, with the points of a grid of fifteen steps per cell that its plane is above added as rows (cutting planes); a last shift lowers it by its largest excess over that grid. Between the grid points it is not proved, and `tests/it/envelope.rs` checks it at the nodes and at five steps per cell (on the grid) and at seven (off it, a tenth of a percent allowed) on every group of the sky130 library. `env` has no lower clamp of slew and load (its pieces do not fall in either), and clamps the slew at `s_hi`; a load or slew outside the domain is outside the claim (the library design rules bound them).
- The domain starts at the largest first slew of the tables and ends at the smaller of the transition limit of the input pin (the library default for a pin without one) and the smallest last slew of the tables. A table with no slew axis or no load axis has a constant in that variable.
- The load of a size is limited to where its output slew is within the transition limit (`c_hi`, `Grid::load_limit`): beyond it the tables saturate and the output is over the limit, so the point is no operating point. The domain also ends where a table falls in the slew by more than 5 percent or 2 ps in some load column (`Grid::rising_up_to`): the delay of a very slow input falls, even below zero, and a fit that does not fall in the slew must stay below the lowest later value.
- `ls` is fitted on the region of the fitted lines of the library (gain and slew range of `lib.fit.*`) with slopes bounded in `fit.rs`, not on the whole table: the tables saturate at the far corners and a convex fit overshoots there.
- A table value at or below zero gets the offset `o` of `fit.rs` (the fit is of `ln(v + o)`, the model subtracts `o`).
- The wire is the Elmore delay of the fixed tree with the sink pin capacitances as loads and no slew degradation; the driver sees the total capacitance (no effective capacitance). Both are optimistic against the timer and are part of the model error the bench prints.
- Arcs of a clock edge launch at time 0 with slew 0 (ideal clocks without latency).
- Deterministic: sums run in index order, no hash order reaches a result, the fits use `libm`.

## Recurring mistakes

- A new term of the model needs a case in the minorant property test (`tests/it/envelope.rs`), which checks every size of every group of the sky130 library, and in the convexity test.
