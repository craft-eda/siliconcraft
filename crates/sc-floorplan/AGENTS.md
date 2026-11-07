# sc-floorplan

## Purpose

Layer 3, see `xtask/layers.toml`. Owns the floorplan: `init` (`init.rs`) turns a snapshot with a netlist and a library set into a `Plan` of die, rows and I/O pin positions, and places the I/O pins with the rules and slot grid of `sc-pins`. `pdn/` is the power grid: `supply.rs` (supply nets and the PG pin rule), `plan.rs` (patterns, strategies, connections, via arrays), `build.rs` (rails, straps, generated and given stacked vias), `check.rs` (connectivity, wires and vias), `remove.rs` (by tag or use), `geom.rs` (rectangles, blockers, the overlap index) and `data.rs` (the `pdn` extension, `PDN`). `tap.rs` places tap cells and end caps: `tapcells` on the rows of the design, `trial_taps` on the rows of a trial overlay (the same planning, `plan_rows`, with the given covers and no names to check). `halo.rs` plans the macro halos of `floorplan.macro_halos`: the placed block instances to fix and one hard placement blockage per macro (outline grown by the halo, clipped to the die, not added twice; `FLP0050` a halo that is not a length, `FLP0051` an unplaced macro, `FLP0052` a macro or halo outside the database units). `tracks.rs` turns the track rules of a step (or the default: the LEF pitch and offset of every routing layer, note `FLP0045`) into track patterns over a die with `sc_db::tracks::make_tracks`, and the change of `floorplan.tracks` (`replace`). The crate has the codes (`codes.rs`, prefix `FLP`). It never changes a design: the commands in `sc-app` (`floorplan.init`, `floorplan.tracks`, `floorplan.supply_nets`, `floorplan.pdn_plan`, `floorplan.pdn`, `floorplan.pdn_check`, `floorplan.pdn_remove`, `floorplan.tapcells`, `floorplan.macro_halos`) apply each plan in one transaction.

- Depends on `sc-api`, `sc-core`, `sc-db` and `sc-pins`, `serde` and `postcard` for the `pdn` record and `rayon`.
- Design pages: `design/floorplan/floorplan-init.md`, `design/floorplan/routing-tracks.md`, `design/floorplan/power-grid.md`.
- Test: `nix develop -c cargo nextest run -p sc-floorplan`.

## Invariants

- `init` reads a snapshot and returns a plan or one diagnostic. Every check runs before a plan exists, so a failure leaves nothing to undo.
- Utilisation, aspect ratio and margin have no default: no published default exists, so the caller states them. The pin layer lists have no default either; the other pin rules (`io_edge`, `io_min_spacing_tracks`, `io_corner_keepout_um`) take the defaults of `sc-pins`, each reported as the note `PIN0001`; `init` computes no slot, layer or keep-out itself.
- `init` plans the tracks of its rules over the die and resolves the pin rules on them, so the pins sit on the tracks it writes; `init_flat` takes the default rule of the pin layers only, with no track note. `FLP0045` to `FLP0049` are the track codes.
- Area is exact integer arithmetic on master sizes in DBU squared; only the core size goes through `f64`.
- Row orientation alternates `N`, `FS` from the bottom row. I/O pins take the slots of `sc_pins::PinRules::spread` on the die (or the core), evenly in port ID order. `IoPins::None` places none. Fixed I/O pins stay (they are not `FLP0004`): their ports get no pin and `sc_pins::Bound::free_slots` leaves out their slots and the excluded intervals of the stored rules (`PinRules::spread_free`); stored rules of single ports with `IoPins::Even` are `PIN0017`. `Plan::geometry` is the settled pin request the command stores. `init_flat` ignores all of this.
- `macros: Option<MacroMode>` has no default: `None` makes a block instance `FLP0005`. `Movable` adds the block area to the core area; `Fixed` also packs the blocks in shelves along the bottom edge (`FLP0016` when one does not fit). `FLP0017` is the note for abstract estimated block views. `FLP0018` is an instance of a module whose definition is kept (`design.keep`); `FLP0006` is any other module instance, and the answer is `design.flatten`.
- One meaning per code. A macro, a hierarchical instance and an empty design are three codes. The notes (`FLP0017`, `PIN0001`) are in `Plan::notes` and the command emits them.
- A plan has at most `MAX_ROWS` rows (`FLP0012`); the design page has the memory per row. Coordinates are checked (`fit`, `whole`), never cast.
- Margin rounding is a proposed convention, not published; keep it labelled so on the design page and in the module docs.
- The `pdn` record names nets by name and shapes by geometry, never by row, so compaction keeps it valid. `pdn::data::FORMAT` stays 1 until the first release candidate, as the root rule on format versions says: a change of the layout of the record changes the design page in place, and a record of another layout is a checkpoint error, never a panic. From the first release candidate on, a change of the layout bumps it.
- The plan is user data: no pattern, connection or via array is built in; a plan names its follow pin layers, `connects` and `via_arrays`, and the corpus kit data gives them with sources. `FLP0029` to `FLP0030` count wires, `FLP0053` vias; `FLP0042` is a generate rule that does not fit, `FLP0055` a via array. The check and the search of the build run in parallel and give the same result at any thread count.
- Supply connections are a rule in the record, never pin table rows: placement and timing must not see supply nets.
- The plan and the supply nets cannot change while a strategy is built (`FLP0024`). A via records the strategy of the shape it lands on, so removing that strategy removes the via. Every strategy whose stack uses a via made by a strategy records it, so it stays until no kept record needs it; a via no strategy made is never recorded.
- Tap positions follow the reference source cited on the power grid page; keep the edge-row and orientation rules with it.
- `init_flat` is `init` for a trial: leaf instances of every module the top reaches (`module_prefixes`, one pass over the instance table), no `FLP0004`, `FLP0006` or `FLP0018`; a shared module is `FLP0044`. Its plan becomes a `PlacementOverlay` (`Plan::overlay`, each pin with its own layer shape); it never goes into the design. It uses the pin rules with every default.

## Recurring mistakes

- Do not widen a code to cover a new case; add a code and a test that raises it.
- A pin may sit on the `hi` edge of the die or core, which `Rect` excludes; the plan stores points, not rectangles, so this is intended. Its shape reaches into the boundary.
- `FLP0003`, `FLP0011` and `FLP0015` are retired and never reused.
