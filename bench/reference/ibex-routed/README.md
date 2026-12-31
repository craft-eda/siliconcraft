# Routed ibex.minimal with OpenRCX parasitics

The reference flow placed and routed `ibex.minimal` (module `ibex_minimal_synth`) on `sky130_fd_sc_hd`. These are its
results, kept for the checks of corners and parasitics. The `sc-power` measurements read it (`SC_POWER_IBEX`), as does the extracted timing mode.

| File | Content | Plain size |
|---|---|---|
| `routed.def.zst` | the routed DEF of OpenROAD (39098 components, 16310 nets, 16021 of them routed) | 28.4 MB |
| `netlist.v.zst` | the netlist of the routed database, with the tie, clock tree and filler cells the flow added | 7.6 MB |
| `flow.sdc` | the SDC of the routed stage (`5_route.sdc` of the flow) | 145 kB |
| `routed-openrcx.spef.zst` | the SPEF of the OpenRCX extraction with the rules file of the platform | 24.8 MB |

- Tool: OpenROAD, commit `6556255d82c707820dd400e9b8cf331b378b735e` (`nix/openroad-rev.nix`); flow scripts and platform
  files of OpenROAD-flow-scripts, commit `d4559fcdd0b460bada482e3f91d36c3bbcf0587c` (`nix/orfs.nix`).
- Library: `sky130_fd_sc_hd`, `tt` corner, technology and cell LEF files of the platform; cell data commit
  `9cb2d7cb8ed4619094263614039a61b6b2d22a88` (`nix/sky130.nix`).
- Inputs: the netlist and SDC that `bench corpus pnr --variant ibex.minimal --kit sky130` kept, with the floorplan of that
  run (utilisation 0.5).
- Command: `bench corpus pnr --flow orfs --variant ibex.minimal --kit sky130 --from placement --from-dir DIR --to routing --cpu-limit 10800`
  (`DIR` is the run folder of the corpus run that kept the inputs).
  After detailed placement it runs clock tree synthesis, global routing, detailed routing and filler cells, then one
  OpenROAD process writes `routed.def` and `netlist.v` and runs
  `extract_parasitics -ext_model_file <platform>/rcx_patterns.rules` and `write_spef routed-openrcx.spef`.
- Run time on the 28-thread build host (20 OpenROAD threads, load average 41 at the start): about 1 h 56 min wall
  and 8.3 CPU hours, almost all of it detailed routing (1 h 53 min); peak memory 4.9 GiB (detailed routing).
- Generated: 2026-11-18.
- Regenerate: first `nix develop .#ref -c cargo xtask bench corpus pnr --variant ibex.minimal --kit sky130`, which keeps
  the netlist, SDC and floorplan, then `nix develop .#ref -c cargo xtask bench corpus pnr --flow orfs --variant ibex.minimal --kit sky130
  --from placement --from-dir <run dir of that corpus run> --to routing --cpu-limit 10800`. The command writes
  `routed.def.zst`, `netlist.v.zst` and `routed-openrcx.spef.zst` under `<sweep folder>/ibex.minimal/orfs/route/` (the
  sweep folder is named at the end of the run); copy the `.zst` files and `flow.sdc` here. Detailed routing took
  6780 s, so the stage limit stays at 10800 s, and a second run with the same inputs restores every stage that the
  cache holds from `out/orfs-cache`. The files do not regenerate byte for byte,
  because multi-threaded detailed routing may differ between runs.
- Unrouted nets: the 289 nets of the DEF that are not routed have at most one connection, so there is nothing to route.
- Check: `ibex_routed_reference_reads` (`xtask-stack/src/pulp/routed_reference.rs`) reads the netlist and the DEF with
  `io.read_verilog` and `io.read_def` and requires no error, 39098 instances and 16021 routed nets.
