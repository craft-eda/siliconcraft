# sc-cmd-view

## Purpose

Layer 4, a command crate (`command-layer` in `xtask/layers.toml`). Holds the design inspection and hierarchy view commands (`design.find`, `design.object`, `view.colour`, `view.select`) and their view-side indexes (`inspect::NetIndex`, `inspect::ObjectIndex`, `hier::HierIndex`, `hier::ViewHier`).

- Depends on `craft-cmd-base` (same-layer) and the lower crates its queries read (`craft-api`, `craft-core`, `sc-ctree`, `craft-db`, `sc-grid`, `craft-kernel`, `craft-text`, `sc-tiles`). Never `sc-app`, `sc-drc`, `sc-route` or `sc-synth`.
- DRC markers (`Kind::Marker`) are decoupled through `inspect::MarkerSource`, registered by `sc-app` when calling `sc_cmd_view::register(reg, Some(markers))`.
- Codes: `codes.rs` holds the `APP` codes raised only by these commands (`APP1417`, `APP1419`, `APP1423`, `APP1424`). The shared inspection codes (`APP1415`, `APP1416`, `APP1418`) live in `craft-cmd-base`.
- Test: `./dev cargo nextest run -p sc-cmd-view`.

## Invariants

- Output of every query is independent of thread count and uses creation order or the documented deterministic order.
- A view query refuses requests past its bounds (`APP1415`) rather than clamping them, and stops walks past their work budget (`APP1417`).
- Every diagnostic code ends its explanation with `Severity: <level>.` and is registered in `sc-app/src/codes.rs` and `xtask-stack/src/codes.rs`.
