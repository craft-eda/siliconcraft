# sc-timing

## Purpose

Layer 3, see `xtask/layers.toml`. Owns the core types of the timer (`types.rs`: IDs, `El`, `Rf`, `Scenario`), its knobs (`knobs.rs`, `TimingKnobs`), its codes (`codes.rs`), the delay calculation (`delay/`: the packed library, table lookup, the fitted estimate), the Steiner trees of net wiring (`wire/steiner`), the wire model on them (`wire/`: unit RC, RC tree and Elmore delay, pi model, effective capacitance, sink delay and slew, the per-net cache), the source of a graph (`source/`: the `TimingSource` contract and the netlist source) the levelised graph (`graph/`: build, levels, loops, value arrays) and the resolution of the stored constraints (`cons/`: units, queries, clocks, I/O delays, loads and drives). It has no propagation or command yet.

- Depends on `sc-api`, `sc-core`, `sc-db`, `sc-io` (the wildcard matcher `sc_io::glob`) and `sc-kernel`. It depends on no engine and no engine depends on it. `sc-app` registers its codes and knobs.
- Codes use the prefix `TIM`, in `CODES`. `TIM00xx` is the crate and the timer, `TIM01xx` the graph and its sources, `TIM02xx` the resolution of constraints (`TIM0206` is not used: `TIM0107` is the code for a spent lookup budget); `TIM04xx` the wires: `TIM0401` unplaced pin, `TIM0402` malformed FLUTE table, `TIM0403` and `TIM0408` unit RC layers, `TIM0404` steiner without `placed`, `TIM0405` to `TIM0407`, `TIM0409` and `TIM0410` the notes of the model fallbacks.
- The FLUTE tables `POWV9.dat` and `POST9.dat` are in `data/flute/` with their licence and origin (`README.md`), and `wire/steiner/lut.rs` embeds them with `include_bytes!`. A build needs no nix and no environment variable. `.gitattributes` marks them `-text`, and the test `embedded_tables_are_unchanged` pins their length and blake3 hash. `THIRD_PARTY.md` holds their notice.
- `wire/steiner`: `steiner()` builds a FLUTE tree up to `timing.pd_degree` pins and a Prim-Dijkstra tree above; `bi1s.rs` is the test oracle. The measurements behind `timing.pd_degree` and `timing.pd_alpha` are the ignored tests of `wire/steiner/measure.rs` (`nix develop .#bench`).
- `wire/`: no quiet fallback. Where the pi model, the Ceff solve or a sink waveform cannot be used and a simpler model stands in, record it in a `FallbackLog` (one note code per reason). The measurement behind `timing.ceff_iterations` is the ignored test `tests/ceff_measure.rs` (`nix develop`). Do not read OpenSTA beyond the case choice and the sink slew rule (GPL-3.0); the code is written from the papers.
- `kernel.backend.sta` is registered in `sc-app`; no command reads it yet.
- Design pages: `timing-engine.md`, `timing-graph.md`, `constraint-resolution.md`, `delay-model.md`, `delay-calculation.md`, `steiner-trees.md`, `timing-correlation.md`.
- Test: `nix develop -c cargo nextest run -p sc-timing`.

## Invariants

- Values are plain `f64` in ps, fF and kOhm, the units of `.sclib`. There is no unit newtype.
- Determinism: results are bit-identical at any thread count. Work is split by data, never by thread count. Parallel work uses only `sc-kernel` building blocks. Float sums run in a fixed order. No `HashMap` iteration reaches output.
- `for_chunks_mut` takes `timing.grain` as its cut, so its closure must be grain-invariant: each element depends on its own index only. A reduction uses `tree_reduce` with its fixed `GRAIN`, never `timing.grain`.
- One writer per vertex and per net cache.
- Every endpoint the timer does not check is reported, never silently left out of WNS and TNS.
- `Scenario(0)` is the only scenario.
- A table lookup extrapolates linearly and never clips. The estimate clamps the gain to the fit range and marks the result `clamped`; the caller counts them for `TIM0303`.
- An arc without a usable fit reads its tables in estimate mode (`PackedLib::estimate_fallback_note`, `TIM0302`). `DelayCalc::arc` and `check` return `None` for an edge without a table: never invent a value.
- The packed library is read-only after `PackedLib::build`; arcs keep `.sclib` order.
- The core reads a design only through `TimingSource`; `graph/` never reads the design tables. The netlist source requires a uniquified design (`TIM0101`) and reads the hierarchy with `sc_db::hier`, as placement does.
- `Graph::build` is deterministic: arcs are made in source order, vertices are numbered by `(level, source pin ID)`, fan-in and fan-out are in arc ID order, and a loop is broken at the arc with the lowest `(start pin ID, arc ID)`. Clock-to-output arcs and latch data-to-output arcs are cut from the levels; checks and disabled arcs never count.
- `cons::resolve` walks the commands in file order and never ignores one: a form it does not resolve is `TIM0203`. Every query or bare name must find something (`TIM0201`); a bare name that two kinds of one priority match is `TIM0204`. A net is found by the flat name of every joined member and listed once. Values leave in ps and fF; a file without `set_units` takes the library units with `TIM0207`. Output order is the order of the keys (port, edge, analysis kind, clock), never hash order.
- Arrays of values (`graph::Values`) are allocated with the graph; a value not computed is NaN.

## Recurring mistakes

- Do not add a unit newtype or a second ID scheme for the same object.
- Do not widen a code. A new case gets a new code in the range of its change.
- Add a new term to `GLOSSARY.md` where it is introduced.
- Do not edit the FLUTE tables by hand; they are OpenROAD files byte for byte. `lookup` in `wire/steiner/flute.rs` follows OpenROAD `flute.cpp`, function `flutes_low_degree` (BSD-3-Clause), for the table conventions (gap and node numbering, the swap of the top pair); the net breaking, the refinement and Prim-Dijkstra are from the papers. Do not read more of the OpenROAD source than that.
- A tree test that uses FLUTE for every degree must set `pd_degree` high; the knob default sends nets of 12 pins and more to Prim-Dijkstra.
