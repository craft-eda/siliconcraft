# sc-floorplan

## Purpose

Layer 3, see `xtask/layers.toml`. Owns the floorplan: `init` (`init.rs`) turns a snapshot with a netlist and a library set into a `Plan` of die, rows and I/O pin positions, and `io_pins.rs` places the pins on the core boundary. `pdn/` is the power grid: `supply.rs` (supply nets and the PG pin rule), `plan.rs` (patterns and strategies), `build.rs` (rails, straps, generated stacked vias), `check.rs` (connectivity), `remove.rs` (by tag or use), `geom.rs` (rectangles, blockers, the overlap index) and `data.rs` (the `pdn` extension, `PDN`). `tap.rs` places tap cells and end caps. The crate has the codes (`codes.rs`, prefix `FLP`). It never changes a design: the commands in `sc-app` (`floorplan.init`, `floorplan.supply_nets`, `floorplan.pdn_plan`, `floorplan.pdn`, `floorplan.pdn_check`, `floorplan.pdn_remove`, `floorplan.tapcells`) apply each plan in one transaction.

- Depends on `sc-api`, `sc-core` and `sc-db`, and `serde` and `postcard` for the `pdn` record.
- Design pages: `design/floorplan/floorplan-init.md`, `design/floorplan/power-grid.md`.
- Test: `nix develop -c cargo nextest run -p sc-floorplan`.

## Invariants

- `init` reads a snapshot and returns a plan or one diagnostic. Every check runs before a plan exists, so a failure leaves nothing to undo.
- No parameter has a default: no published default exists, so the caller states utilisation, aspect ratio and margin.
- Area is exact integer arithmetic on master sizes in DBU squared; only the core size goes through `f64`.
- Row orientation alternates `N`, `FS` from the bottom row. I/O pins go counter-clockwise from the lower-left corner of the core, in port ID order.
- `macros: Option<MacroMode>` has no default: `None` makes a block instance `FLP0005`. `Movable` adds the block area to the core area; `Fixed` also packs the blocks in shelves along the bottom edge (`FLP0016` when one does not fit). `FLP0017` is the note for abstract estimated block views. `FLP0018` is an instance of a module whose definition is kept (`design.keep`); `FLP0006` is any other module instance, and the answer is `design.flatten`.
- One meaning per code. A macro, a hierarchical instance and an empty design are three codes. `FLP0015` is a note: `Plan::notes` carries it and the command emits it.
- A plan has at most `MAX_ROWS` rows (`FLP0012`); the design page has the memory per row. Coordinates are checked (`fit`, `whole`), never cast.
- Pin spacing, margin rounding and the pin shape are proposed conventions, not published; keep them labelled so on the design page and in the module docs.
- The `pdn` record names nets by name and shapes by geometry, never by row, so compaction keeps it valid. A change of the layout of an existing field bumps `pdn::data::FORMAT`.
- Supply connections are a rule in the record, never pin table rows: placement and timing must not see supply nets.
- The plan and the supply nets cannot change while a strategy is built (`FLP0024`). A via records the strategy of the shape it lands on, so removing that strategy removes the via. Every strategy whose stack uses a via made by a strategy records it, so it stays until no kept record needs it; a via no strategy made is never recorded.
- Tap positions follow the reference source cited on the power grid page; keep the edge-row and orientation rules with it.
- `init_flat` is `init` for a trial: leaf instances of every module the top reaches (`module_prefixes`, one pass over the instance table), no `FLP0004`, `FLP0006` or `FLP0018`; a shared module is `FLP0044`. Its plan becomes a `PlacementOverlay` (`Plan::overlay`); it never goes into the design. `init` is unchanged.

## Recurring mistakes

- Do not widen a code to cover a new case; add a code and a test that raises it.
- A pin on the core boundary may sit on the `hi` edge, which `Rect` excludes; the plan stores points, not rectangles, so this is intended.
