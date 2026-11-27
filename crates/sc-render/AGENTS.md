# sc-render

## Purpose

Layer 7 drawing for the workstation: presentation styles (`style.rs`), fill patterns (`fill_pattern.rs`) and the viewport (`viewport.rs`). The tile pyramid viewer lives in `sc-ui`.

## Invariants

- Viewport pan and zoom keep world and screen coordinates consistent.
