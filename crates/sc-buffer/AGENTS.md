# sc-buffer

## Purpose

Layer 2, see `xtask/layers.toml`; may use `sc-steiner`, its same-layer exception. Owns the buffering that the optimiser and clock tree synthesis share: the stage model, the buffer cell record, terminal clustering, the choice of a buffer, the van Ginneken dynamic program and the sizes of a cell. It reads plain data and the trait `StageModel` only; it takes no timer, no design and no transaction. `sc-opt` builds the trees of `opt.buffer` with it, `sc-cts` the repeaters and the net model of `cts.refine`; `sc-timing` implements `StageModel` with the timer (`StageCalc`).

- Depends on `sc-api` (diagnostics), `sc-core`, `sc-db` (library masters, for `sizes.rs`) and `sc-steiner`. No dependency on the timer, a step or an engine.
- `stage.rs`: `StageModel` (one stage: a buffer, or for the driver any cell, at a place driving sinks; a model implements `stage_detail` and `driver_stage_detail`, per edge the load, the delay and the output slew and per sink the wire delay and slew (`StageDetail`, `SinkWire`; NaN for an edge without an arc), and the wire RC for Elmore; `estimate` and `estimate_driver` are `StageDetail::est` of the detail, the one function that makes the maxima; a model does not override them (a review rule, the trait cannot forbid it); `StageDetail::worst_sinks` is the worse edge per sink, which clock tree refinement reads; `StageDetail::uniform` is a stage with no edges and no wire, for test models), `StageSink`, `StageEst`, `BufferCell` (limits resolved for the net, the offsets of its pins from its place: a stage starts at `out_at`, a buffer input is `input_term` at `in_at`), `Src`, `Term` (whose `pts` are the pins a child segment left on its input net at their places, used by every stage estimate), `Q_FREE`, `DriverIn` and `BuildKnobs`.
- `cluster.rs`: one level of a tree. `Cx::order` (depth first along the Steiner tree, along a Hilbert curve above `curve_terms`, by pin ID for the logical topology) and `Cx::cut` (clusters of one stage of the largest buffer, a bisection on the prefix); `centroid`, `hilbert_index`, `curve_order`.
- `choose.rs`: the buffer of a cluster (`pick`, the smallest by area that meets the limits, else the largest), `by_area`, `largest`, `largest_of`.
- `vg.rs`: `Vg`, the dynamic program over the Steiner tree of a set of terminals (solutions of capacitance, required time and cost, pruned by dominance on two of them; several buffer sizes; stages checked through `StageModel`; objective least area, or the largest required time with `BuildKnobs::full`), and `Shape`, its candidate positions. The brute-force test in `tests/it/vg.rs` mirrors the candidate slots of `Shape`; change both together.
- `sizes.rs`: `Sizes`, the groups of cells that can replace each other (`compatible`, the check `sc-opt`'s `verify` makes of a resize) and, per cell, the targets of a strictly larger area in (area, ID) order, without the cells the caller's name filter excludes, Liberty `dont_use`, special-purpose, estimated, block or function-less cells.
- No codes of its own: every error is the diagnostic of the `StageModel` it passes on. The codes of the trees (`OPT`) are raised by `sc-opt`, which owns their meaning.
- Design page: `design/frontend-and-synthesis/timing-driven/sizing-and-buffering.md`.
- Test: `nix develop -c cargo nextest run -p sc-buffer`.

## Invariants

- Output is a function of the inputs only: orders break ties by index or cell ID, no hash order reaches an output.
- Arrays are sized by the terminals of one level, the candidates and solutions of one net or the cells of the library set, never by the design.
- A stage is checked through `StageModel` only; nothing here computes a delay, a slew or a wire load itself, except the Elmore terms of the dynamic program from `StageModel::wire_rc`.
