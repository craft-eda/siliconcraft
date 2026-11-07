# Routed DEF of a generated sky130 netlist

`routed.def` is the DEF that OpenROAD wrote after placing and routing the netlist of
`def_roundtrip::netlist()` (16 flops and 17 `xor2_1` cells of `sky130_fd_sc_hd`, 36 nets) with
a power grid (`met1` follow pins, `met4` stripes). It is 33 kB of generated reference data and
is read by the unit tests of `xtask/src/def_roundtrip.rs`.

- Tool: OpenROAD, commit `6556255d82c707820dd400e9b8cf331b378b735e` (`nix/openroad-rev.nix`).
- Library: `sky130_fd_sc_hd` technology LEF and cell LEF files of commit
  `9cb2d7cb8ed4619094263614039a61b6b2d22a88` (`nix/sky130.nix`).
- Generated: 2026-11-01.
- Regenerate: `nix develop .#ref -c cargo xtask bench def-roundtrip --update-fixture`.
  The flow script is in `xtask/src/def_roundtrip.rs` (`SCRIPT`).

# Routed DEF of a generated ASAP7 netlist

`asap7-routed.def` is the DEF that OpenROAD wrote after placing and routing a generated netlist
of 16 flops, 17 `XOR2xp5` and 16 `INVx1` cells of `asap7sc7p5t` RVT, with the platform power grid
and track rules of OpenROAD-flow-scripts. `cargo xtask bench drc-compare` checks it against the
LEF files of the flow's platform.

- Tool: OpenROAD, commit of `nix/openroad-rev.nix`; platform files: `nix/orfs.nix`.
- Generated: 2026-11-07.
- Regenerate: `nix develop .#ref -c cargo xtask bench drc-asap7-fixture`.
