# sc-cmd-blocks

## Purpose

Layer 4, a command crate (`command-layer` in `xtask/layers.toml`). Holds the `blocks.*` commands over `sc-blocks`: `blocks.check` (read a constraint file and check it against a netlist part and a base floorplan part) and `blocks.resolve` (the same, then write the new floorplan part). `register(reg)` adds the commands; `sc-app` registers it (`registry::entries`).

- Depends on `sc-api`, `sc-kernel`, `sc-blocks`, `sc-bundle`, `schemars` and `serde`. Never `sc-app`.
- Codes: none of its own; the commands raise the `BLK` codes of `sc-blocks` and the `BND` codes of `sc-bundle`.
- Reference: `formats/blocks.md`. Design: `design/placement/blocks.md`.
- Test: `nix develop -c cargo nextest run -p sc-cmd-blocks`; the commands end to end are the help examples (`cargo xtask help-examples`), over a small bundle that the setup of the help examples writes.

## Invariants

- The commands are queries: they change nothing in the design. `blocks.resolve` writes only the folder `out`.
- Every diagnostic of a run is emitted in order; a run with an error emits the others and fails with the first error.
- The bundle parts are given by their manifests, which are inputs of the step key with the constraint file: a manifest names every column file by its hash and the reader checks those hashes, so a changed part changes the key. `blocks.resolve` refuses an output folder that is the folder of the base part (`BLK0052`).
