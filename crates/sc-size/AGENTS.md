# sc-size

## Purpose

Layer 2, see `xtask/layers.toml`. Owns the sizing bound model: a delay model of a placed netlist built from the fitted Liberty lines (`sc-libbuild` `fit.rs`: `d = a + b*h + c*s + e*ln(s)`, `s_out = f + g*h + k*s`) with the size of every cell as a continuous coordinate, and the timing of a netlist in that model. Plain data in, plain data out: it takes masters (`sc_db::library::Master`) and a `Network` that the caller builds from a timer and its wire trees, and it takes no timer, no design and no transaction. `bench timing-correlate --placed DIR --bound` (`xtask-stack/src/timing/bound.rs`) prints the model against the timer and the judge.

- Depends on `sc-api` (diagnostics) and `sc-db` (library masters). No timer, no engine.
- Codes use the prefix `SIZ`, in `CODES`. One meaning each: `SIZ0001` an arc with a negative load slope, `SIZ0002` a negative load slope of the output slew, `SIZ0003` a pin with no transition limit, `SIZ0004` cells of a group whose arcs or fits differ, or an empty slew domain, `SIZ0005` a timing loop in the network, `SIZ0006` a group with no reference pin or an arc with no output slew fit, `SIZ0007` a negative input slew term of the output slew, `SIZ0008` missing library data (area, capacitance, gain capacitance, an empty group), `SIZ0009` a fitted delay that falls in the input slew. Each means "no bound" for the group or the network it names; none is silently replaced.
- `group.rs`: `Group` (the discrete sizes of one cell family as a size coordinate `x_i = C_ref,i / C_ref,min`, the `env` and `ls` coefficients per pin, arc and edge, the area coefficient). `env` is the optimistic envelope: at every discrete size it is at most that size's fitted delay, output slew, pin capacitance and area, for every input slew of the domain. `ls` is the least-squares model of the same form and is a continuous optimum, never a bound.
- `network.rs`: `Network` (cells, pins, nets with their RC trees, source arrivals), the Elmore loads and delays, the timing of a network in a model for given sizes, and the stage evaluations the bench compares with the timer.

## Invariants

- The delay of an arc in the model is `max(M0, M1(s)) + r * C_load / x` with the slew `s` clamped to the domain `[s_lo, s_hi]` of the group arc. `M0` is the least value of the fitted slew part over the domain and sizes, `M1` one affine nondecreasing minorant, the chord of the minimum over the sizes. Both are lower bounds, so their maximum is one. The fitted lines are bounded, not replaced.
- The domain ends at the smallest sampled slew of the fits and at the smaller of the transition limit of the input pin and the largest sampled slew of the fits. A fit that falls in the input slew at an end of its sampled range is refused (`SIZ0009`), because each size clips the slew to its own range and the minorants assume a nondecreasing part.
- The wire is the Elmore delay of the fixed tree with the sink pin capacitances as loads and no slew degradation; the driver sees the total capacitance (no effective capacitance). Both are optimistic against the timer and are part of the model error the bench prints.
- Arcs of a clock edge launch at time 0 with slew 0 (ideal clocks without latency).
- Deterministic: sums run in index order, no hash order reaches a result.

## Recurring mistakes

- A new term of the model needs a case in the envelope property test (`tests/it/envelope.rs`), which checks every size of every group of the sky130 library.
