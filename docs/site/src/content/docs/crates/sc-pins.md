---
title: sc-pins
description: I/O pin rules and the slot grid shared by every pin step.
---

Layer 2. It may use any crate of a lower layer.

`sc-pins` owns the I/O pin geometry that every pin step shares:

- the pin rules: the boundary (die or core), a layer per edge direction, the minimum spacing in tracks and the corner keep-out, with the defaults of the reference pin placer and their notes (`resolve`, `PinRules`),
- the slot grid of a boundary, numbered counter-clockwise from the lower-left corner, any slot computed from its index (`SlotGrid`), the even spread of pins in order, and the pin shape,
- the port rules a person sets (groups, edge intervals, mirrored pairs, excluded intervals, layer rules), tied to a design by `bind` (`Bound::allows`, `Bound::free_slots`, `Bound::check_region_slots`),
- the pin rule file (`file::parse`, `file::build`) and the `pin_rules` extension that stores the geometry and the rules (`PinRecord`),
- the pin check, one code per violation kind (`check`),
- the slot assignment of `floorplan.place_pins`: groups and mirrored pairs as units, then sections of the free slots with an exact assignment each, or the nearest free slot (`assign`),
- the codes (prefix `PIN`).

It depends on `craft-api`, `craft-core` and `craft-db`, and on `pathfinding` for the exact assignment. `sc-floorplan` uses it for `floorplan.init`, `sc-app` for the pin steps.

Design pages: [Floorplan init](/design/floorplan/floorplan-init/), [Pin rules](/design/floorplan/pin-rules/), [I/O pin assignment](/design/floorplan/pin-assignment/). Reference: [Pin rule file](/formats/pin-rules/).
