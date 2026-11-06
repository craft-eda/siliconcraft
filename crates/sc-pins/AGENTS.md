# sc-pins

## Purpose

Layer 2, see `xtask/layers.toml`. Owns the I/O pin geometry that every pin step shares: the pin rules (`rules.rs`: boundary, a layer per edge direction, minimum spacing in tracks, corner keep-out, their published defaults and the checks) and the slot grid they give on a boundary (`slots.rs`: `SlotGrid`, slots numbered counter-clockwise from the lower-left corner, the even spread, the pin shape). `floorplan.init` (through `sc-floorplan`) uses it; the manual pin steps, the slot assignment and pins that move in global placement are to use the same interface, not a copy.

- Depends on `sc-api`, `sc-core` and `sc-db` (library layers). No dependency on a step or an engine.
- Codes use the prefix `PIN`, in `CODES`.
- Design page: `design/floorplan/floorplan-init.md` (the pin rules and slots sections).
- Test: `nix develop -c cargo nextest run -p sc-pins`.

## Invariants

- The slot grid and the defaults follow the reference pin placer (user guide and source at the pinned OpenROAD commit, cited on the design page); keep the source with them. The even spread, the pairing of `io_layer` with the next routing layer and the pin shape are our conventions; keep them labelled so.
- A `SlotGrid` holds four index ranges, not the slots: its memory does not grow with the boundary, and any slot is computed from its index in constant time.
- Each default taken is one note `PIN0001` naming the parameter and the value. One meaning per code.
- The parameter names in the messages (`io_edge`, `io_min_spacing_tracks`, `io_corner_keepout_um`, `io_layer`) are those of every step that takes pin rules.

## Recurring mistakes

- Do not compute slots, layers or keep-outs in a step; call `resolve` and `PinRules::grid`.
