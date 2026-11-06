# sc-pins

## Purpose

Layer 2, see `xtask/layers.toml`. Owns the I/O pin geometry that every pin step shares: the pin rules (`rules.rs`: the layer lists of each edge direction, the boundary, minimum spacing in tracks, corner keep-out, their published defaults and the checks) and the slot grid they give on a boundary (`slots.rs`: `SlotGrid`, the union of the slots of the layers of each edge, numbered counter-clockwise from the lower-left corner, each slot with its layer; the even spread; the pin shape). `floorplan.init` (through `sc-floorplan`) uses it; the manual pin steps, the slot assignment and pins that move in global placement are to use the same interface, not a copy.

- Depends on `sc-api`, `sc-core` and `sc-db` (library layers). No dependency on a step or an engine.
- Codes use the prefix `PIN`, in `CODES`.
- Design page: `design/floorplan/floorplan-init.md` (the pin rules and slots sections).
- Test: `nix develop -c cargo nextest run -p sc-pins`.

## Invariants

- The slot grid and the defaults follow the reference pin placer (user guide and source at the pinned OpenROAD commit, cited on the design page); keep the source with them. The even spread, the order of the slots of two layers at one position and the pin shape are our conventions; keep them labelled so. The layer lists have no default.
- The slots are on the tracks the caller gives `resolve` (`sc_db::tracks::tracks_of`, or the tracks a floorplan step is making), one slot grid per track pattern, the last slot on a track of the pattern; a pin layer without tracks along its edges is `PIN0007`. `PIN0003` is retired and never reused.
- A `SlotGrid` holds the positions of one bottom and one left edge (16 bytes each) and finds any slot from its index in constant time. The minimum spacing holds per layer; two layers may share a position.
- Each default taken is one note `PIN0001` naming the parameter and the value. One meaning per code.
- The parameter names in the messages (`io_layers_horizontal`, `io_layers_vertical`, `io_edge`, `io_min_spacing_tracks`, `io_corner_keepout_um`) are those of every step that takes pin rules.

## Recurring mistakes

- Do not compute slots, layers or keep-outs in a step; call `resolve` and `PinRules::grid`.
