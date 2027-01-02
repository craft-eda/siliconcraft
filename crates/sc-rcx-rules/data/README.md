# Data

- `sky130hd-rcx_patterns.rules`: the OpenRCX extraction rules of the sky130hd platform, unmodified.
  - Repository: `The-OpenROAD-Project/OpenROAD-flow-scripts`
  - Commit: `d4559fcdd0b460bada482e3f91d36c3bbcf0587c` (the pin of `nix/orfs.nix`)
  - Path: `flow/platforms/sky130hs/rcx_patterns.rules` (`flow/platforms/sky130hd/rcx_patterns.rules` is a link to it)
  - SHA-256: `d5bd9b1077ceac9929416abca272a6d52e51cd9a575453a31d129817bb286476`
  - Licence: unknown. The platform folder has no licence file at that commit, and `nix/orfs.nix` notes that the platform files carry their own licences. The file is generated from the SkyWater sky130 process data. It is an open row in `data-sources.toml`, which holds the source and licence of every stored data file.
- `rcx-inventory.tsv`: the inventory of the rules reader (see `src/constructs.rs`).
