# craft-testdata

## Purpose

Layer 0, see `xtask/layers.toml`. Owns the test data that tests of other crates share: the paths of the external kits (`sky130_hd`, `asap7`, `asap7_ccs`, `sky130_sram`, `sky130_io`, `openroad_pad_test`, `ihp_io`, `ics55`, `ics55_sram`, read from the `SC_*` variables that `nix develop` sets), the SRAM macro names (sky130 and ICsprout55), the Bookshelf fixture folder, and the fixtures of `crates/sc-io/testdata/` that tests include as text (`SKY130_SMALL_V`, `SKY130_FLAT_V`, `SKY130_SMALL_DEF`, `SKY130_FLAT_DEF`, `ORFS_PINS_DEF`, `LEF60`, `SKY130_60_DEF`, `SCANCHAINS_58_DEF`, and the KLayout technology files `SKY130HD_LYT` and `ASAP7_LYT`), and the two-domain power intent design of `data/upf/two_domain/` (`TWO_DOMAIN_TOP_V`, `TWO_DOMAIN_TOP_UPF`; its `README.md` says what it holds). `stage_nets` generates independent sky130 stage nets (a driver, its wire and 1 to 64 sinks, in plain data with the netlist, DEF and SDC as text) for the stage bench (`bench timing-correlate --stages`) and the stage-model tests of `sc-timing`; its numbers come from one `splitmix64`, so a seed gives the same nets everywhere, and nothing generated is stored.

- No dependencies and no codes. A crate takes it as a dev-dependency only, except `xtask-stack`, which takes it as a dependency for the stage bench. The equivalence group never reaches it.
- The fixture files stay in `crates/sc-io/testdata/`, because help examples and the guide name those paths. This crate includes them with `include_str!("../../sc-io/testdata/...")`, so `cargo xtask` selects `craft-testdata` and its dependents when one changes, and the test cache counts them as fixtures.
- Design page: `design/platform/crate-layering.md`.

## Invariants

- A kit path function panics with the variable name when it is not set; it never falls back to a guess. The exceptions are `asap7_ccs` (the 1 GB of unpacked CCS files is an optional kit), `ics55` and `ics55_sram` (about 340 MB, optional kits). They return `None`, and the caller skips with a printed reason.
- `bookshelf_tiny` reads `CARGO_MANIFEST_DIR` at run time and names the folder as a sibling (`../sc-io/testdata/bookshelf/tiny`), so a cloned build does not name another worktree.

## Recurring mistakes

- Do not add a dependency or a format type here: the crate must stay below every reader.
- A test that needs a kit variable calls the function here; it does not read the variable itself.
