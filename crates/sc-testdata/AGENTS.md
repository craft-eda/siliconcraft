# sc-testdata

## Purpose

Layer 0, see `xtask/layers.toml`. Owns the test data that tests of other crates share: the paths of the external kits (`sky130_hd`, `asap7`, `sky130_sram`, `sky130_io`, `openroad_pad_test`, `ihp_io`, read from the `SC_*` variables that `nix develop` sets), the three SRAM macro names, the Bookshelf fixture folder, and the fixtures of `crates/sc-io/testdata/` that tests include as text (`SKY130_SMALL_V`, `SKY130_FLAT_V`, `SKY130_SMALL_DEF`, `SKY130_FLAT_DEF`, `ORFS_PINS_DEF`, `LEF60`, `SKY130_60_DEF`, `SCANCHAINS_58_DEF`, and the KLayout technology files `SKY130HD_LYT` and `ASAP7_LYT`), and the two-domain power intent design of `data/upf/two_domain/` (`TWO_DOMAIN_TOP_V`, `TWO_DOMAIN_TOP_UPF`; its `README.md` says what it holds).

- No dependencies and no codes. A crate takes it as a dev-dependency only. The equivalence group never reaches it.
- The fixture files stay in `crates/sc-io/testdata/`, because help examples and the guide name those paths. This crate includes them with `include_str!("../../sc-io/testdata/...")`, so `cargo xtask` selects `sc-testdata` and its dependents when one changes, and the test cache counts them as fixtures.
- Design page: `design/platform/crate-layering.md`.

## Invariants

- A kit path function panics with the variable name when it is not set; it never falls back to a guess.
- `bookshelf_tiny` reads `CARGO_MANIFEST_DIR` at run time and names the folder as a sibling (`../sc-io/testdata/bookshelf/tiny`), so a cloned build does not name another worktree.

## Recurring mistakes

- Do not add a dependency or a format type here: the crate must stay below every reader.
- A test that needs a kit variable calls the function here; it does not read the variable itself.
