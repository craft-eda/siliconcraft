# sc-macro

## Purpose

Layer 3, see `xtask/layers.toml`; may use `sc-floorplan` and `sc-place`, its same-layer exceptions. Owns automatic macro placement: the interface every placer implements and the placers. `problem.rs` is the interface: `Problem::build` reads a snapshot once into what every placer gets (the macros to place, which are the block instances that are not fixed, with their masters, the upright orientations their `SYMMETRY` allows and their signal pin count per side; the fixed macros grown by their keep-outs and the hard blockages as obstacles; the core; the halo and the channel in DBU; the scopes of the recorded hierarchy with their own cells; the scope of every object; the `sc_place::PlaceModel` of the netlist), `Placer` is the trait (`name`, `place(&Problem, &Env) -> Outcome`), `Placement` is one corner (the DEF component location) and one orientation per macro in problem order, `verify` checks a result (`MAC0005`), and `Problem::keepout` is the pin-aware keep-out rule every placer uses: half the channel of the side's direction on a side with pins (at least the halo), the halo elsewhere. `lib.rs` selects a placer by the variant of `Settings`, which carries its settings (`placer`, `PLACERS`). `hier/` is the placer `hier` (Hier-RTLMP family, one level): `cluster.rs` (clusters from the scopes), `tile.rs` (tilings of the macros of one master in one cluster, four row and column patterns), `nets.rs` (bundled nets), `anneal.rs` (sequence pair annealing), `finish.rs` (tiles to macros, pusher, pattern and mirror on real pins, grid), `knobs.rs` (`floorplan.macro_hier`). `re2map/` is the placer `re2map` (Re2MaP family): `conn.rs` (the connection matrix, integer counts), `abplace.rs` (the angles on the ellipse), `btree.rs` (the corner packing tree), `relocate.rs` (blocks per corner, preference, slots, evolutionary search), `knobs.rs` (`floorplan.macro_re2map`), `mod.rs` (the rounds with `sc_place::mixed::prototype`); it reuses `hier/cluster.rs` for its groups and clusters. `seqpair.rs` is the sequence pair packing. The command `floorplan.place_macros` in `sc-app` takes the placer name as a required parameter.

- Depends on `craft-api`, `craft-core`, `craft-db`, `sc-floorplan` (`allowed_orients`), `craft-kernel`, `sc-place` (the placement model) and `libm`.
- Codes use the prefix `MAC`, in `CODES`.
- Design page: `design/floorplan/automatic-macro-placement.md`.
- Test: `./dev cargo nextest run -p sc-macro`; the command tests are `crates/sc-app/tests/it/place_macros.rs`.

## Invariants

- A placer reads the `Problem`, never the database, and changes nothing. The command commits.
- No lever has a default: the halo and the channel come from the caller (kit data), and the placer from a required parameter. A design that does not fit is `MAC0004` with the numbers and the levers (utilisation, aspect ratio, channel, halo).
- A placer gives the same result at any thread count. Parallel work goes through `craft_kernel::try_map`; each annealing run is serial on its own random stream (`Env::rng` with a task key fixed by the run index; the command sets `Env::stream`, so the label of the step is not in the key, and a child `Env` has to take it over), runs are chosen by (fits, cost, index), and the work is charged before the parallel batch, so a budget stops at the same place on every run.
- Positions are integer DBU; floats only for costs, summed in a fixed order, with `libm` for `exp` and `log`.
- `re2map`: the search tasks take their random streams from `re2map::relocate::key` (round, attempt, task); a corner tree is packed by `btree::Tree::pack` alone, and a candidate that moves a macro packed before is infeasible. Each side with pins keeps its keep-out inside the core.
- Macros stay upright (`N`, `FN`, `FS`, `S`): Hier-RTLMP keeps the orientation of the poly, and the reference implementation allows those four.
- The direction-aware term (`floorplan.macro_hier.wide_weight`) is our own and unpublished; it stays off by default unless a measurement on the design page says otherwise.

## Recurring mistakes

- Do not widen a code; add one. `MAC0005` is a fault of a placer, not of the input. `MAC0009` is the `re2map` form of no fit (a macro no corner takes), `MAC0004` the `hier` form.
- A new placer adds its name to `PLACERS`, a variant to `Settings` with its branch in `Settings::name` and `placer`, a variant to `PlacerParam` of the command and a section on the design page, and its knobs get their own namespace.
