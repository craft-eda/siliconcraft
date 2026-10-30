# sc-floorplan

## Purpose

Layer 3, see `xtask/layers.toml`. Owns the floorplan: `init` (`init.rs`) turns a snapshot with a netlist and a library set into a `Plan` of die, rows and I/O pin positions, and `io_pins.rs` places the pins on the core boundary. The crate has the codes (`codes.rs`, prefix `FLP`). It never changes a design: the command in `sc-app` (`floorplan.init`) applies the plan in one transaction.

- Depends on `sc-api`, `sc-core` and `sc-db` only.
- Design page: `design/floorplan-and-placement/floorplan-init.md`.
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

## Recurring mistakes

- Do not widen a code to cover a new case; add a code and a test that raises it.
- A pin on the core boundary may sit on the `hi` edge, which `Rect` excludes; the plan stores points, not rectangles, so this is intended.
