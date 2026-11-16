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

# Antenna report of the routed sky130 DEF

`antenna-report.txt` is the report of OpenROAD's antenna checker on `routed.def`: every net, pin
and layer with the partial and cumulative ratios, two decimals each, with no violation. The unit
test of `cargo xtask bench antenna-compare` (`xtask-stack/src/antenna_compare.rs`) compares it
with `route.antenna_check` without OpenROAD.

- Tool: OpenROAD, commit `6556255d82c707820dd400e9b8cf331b378b735e` (`nix/openroad-rev.nix`).
- Inputs: `routed.def` and the platform files `sky130_fd_sc_hd.tlef` and
  `sky130_fd_sc_hd_merged.lef` of `SC_ORFS` (`nix/orfs.nix`).
- Command: `read_lef` of both LEF files, `read_def routed.def`,
  `check_antennas -verbose -report_file antenna-report.txt`.
- Generated: 2026-11-16.
- Regenerate: `nix develop .#ref -c cargo xtask bench antenna-compare --def bench/reference/routed-def/routed.def --kit sky130 --out DIR`
  and copy `DIR/openroad-antennas.txt`.
