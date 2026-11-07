# sc-pins

## Purpose

Layer 2, see `xtask/layers.toml`. Owns the I/O pin geometry that every pin step shares: the pin rules (`rules.rs`: the layer lists of each edge direction, the boundary, minimum spacing in tracks, corner keep-out, their published defaults and the checks) and the slot grid they give on a boundary (`slots.rs`: `SlotGrid`, the union of the slots of the layers of each edge, numbered counter-clockwise from the lower-left corner, each slot with its layer; the even spread; the pin shape), the port rules (`ports.rs`: groups, edge intervals, mirrored pairs, excluded intervals, layer rules; `bind` ties them to a design as `Bound` with `allows`, `free_slots` and `check_region_slots`), the pin rule file (`file.rs`: `parse` and `build`, our TOML format), the stored record (`record.rs`: the `pin_rules` extension, `PinRecord`, `PIN_RULES`), the pin check (`check.rs`: one code per violation kind) and the slot assignment (`assign.rs`: `assign`, groups and mirrored pairs as units, then sections with an exact assignment each, or the nearest free slot; `Anchor`, `Want`, `Limit`). `floorplan.init` (through `sc-floorplan`) and the pin steps in `sc-app` (`floorplan.place_pins` for the assignment) use it; pins that move in global placement are to use the same interface, not a copy.

- Depends on `sc-api`, `sc-core` and `sc-db` (library layers), `serde` and `postcard` for the record, `toml` for the rule file, `pathfinding` (pinned, `kuhn_munkres_min` for the section assignment) and `rayon`. No dependency on a step or an engine.
- Codes use the prefix `PIN`, in `CODES`.
- Design pages: `design/floorplan/floorplan-init.md` (the pin geometry and slots), `design/floorplan/pin-rules.md` (the port rules, the steps and the check), `design/floorplan/pin-assignment.md` (the slot assignment and its measurements). Reference page of the rule file: `formats/pin-rules.md`.
- Test: `nix develop -c cargo nextest run -p sc-pins`.

## Invariants

- The slot grid and the defaults follow the reference pin placer (user guide and source at the pinned OpenROAD commit, cited on the design page); keep the source with them. The even spread and the order of the slots of two layers at one position are our conventions; keep them labelled so. The pin shape is the layer width and `pin_depth`, the length of the reference (`IOPlacer::computePinSize`, also cited on the design page), from the `AREA` and the grid of `PinTech`; there is no second copy of the rule. A size the user gives is never lengthened (`PIN0043`). The layer lists have no default.
- The slots are on the tracks the caller gives `resolve` (`sc_db::tracks::tracks_of`, or the tracks a floorplan step is making), one slot grid per track pattern, the last slot on a track of the pattern; a pin layer without tracks along its edges is `PIN0007`. `PIN0003` is retired and never reused.
- A `SlotGrid` holds the positions of one bottom and one left edge (16 bytes each) and finds any slot from its index in constant time. The minimum spacing holds per layer; two layers may share a position.
- Each default taken is one note `PIN0001` naming the parameter and the value. One meaning per code.
- The record names ports and layers by name and intervals in DBU from the lower-left corner of the boundary; patterns are expanded when the rules are set. A change of the layout of an existing field bumps `record::FORMAT`.
- The rules are user input: no step chooses a policy. `file::build` checks values, references and contradictions; `check` reports each violation kind with its own code (`PIN0022` to `PIN0033`, `PIN0042`), groups and pairs over the members with a pin on an edge. The check is parallel and its findings are in pin order at any thread count.
- The assignment (`assign`) is a function of its input at any thread count: the slot searches, the section costs and the sections' exact assignments run in parallel and are collected in order; the groups, the pairs, the section step and the nearest method are in rule or port order. A cost is the half-perimeter of an anchor box and the slot, in doubled DBU (exact). The cost of a port in a section is its cheapest slot there (our change of the reference's middle slot, measured on the design page). Each code of the step (`PIN0037` to `PIN0041`) means one thing.
- The parameter names in the messages (`io_layers_horizontal`, `io_layers_vertical`, `io_edge`, `io_min_spacing_tracks`, `io_corner_keepout_um`) are those of every step that takes pin rules.

## Recurring mistakes

- Do not compute slots, layers or keep-outs in a step; call `resolve` and `PinRules::grid`.
- Do not test a pin against the port rules in a step; call `bind` and `Bound::allows` or `check`.
