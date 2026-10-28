---
title: Timing correlation references
---

## Decision

The slack correlation gate compares our timer with two external open-source tools, both built by nix and available only in `nix develop .#ref` (Linux only):

- **OpenSTA**, commit `b3e1b3989809e1c70f265a9e7be33438c3ebf8bf` (version 3.1.0), in `nix/opensta.nix`. Environment variable `SC_OPENSTA`; the binary is `$SC_OPENSTA/bin/sta`. GPL-3.0.
- **OpenROAD**, commit `6556255d82c707820dd400e9b8cf331b378b735e`, in `nix/openroad.nix`. Environment variable `SC_OPENROAD`; the binary is `$SC_OPENROAD/bin/openroad`. BSD-3-Clause; the OpenSTA copy in its `src/sta` is GPL-3.0.

The same shell also holds the reference synthesis tools (see [Reference synthesis](/design/frontend-and-synthesis/reference-synthesis/)). Neither timing tool is in the default shell, so `cargo xtask ci` never builds them. Neither is linked: `cargo xtask bench` runs them as separate processes and reads their text output. `cargo xtask cache --gcroots --ref` keeps both in the nix store between garbage collections.

`cargo xtask bench ref-tools` is the smoke test. Both tools read the sky130 Liberty file and a netlist of one buffer, time the path from the input to the output against a virtual clock, and must print the same setup slack, a positive one equal to the expected 9.948 ns.

## Evidence

- nixpkgs packages neither tool, so both are derivations with fixed source hashes. OpenSTA needs CUDD; OpenROAD builds with the GUI and the Python interface off, takes its OR-Tools and Abseil pins from the nixpkgs OR-Tools package, and builds only the `openroad` target.
- OpenROAD fixes its own version string only from git; the derivation sets it to the commit.
- OpenROAD commands at the pinned commit. The syntax is shortened to the options that matter here; the full text is the output of `help <command>`.
  - `read_lef [-tech] [-library] [-tech_name name] filename`, `read_def [-floorplan_initialize|-incremental] [-continue_on_errors] [-tech name] [-chip chip_name] filename`, `read_liberty [-corner corner] [-min] [-max] [-infer_latches] filename`, `read_sdc [-echo] [-mode mode_name] filename`. A design links only after the technology LEF and the cell LEF files are read.
  - `set_wire_rc [-clock] [-signal] [-data] [-layers layers] [-layer layer] [-h_resistance h_res] [-h_capacitance h_cap] [-v_resistance v_res] [-v_capacitance v_cap] [-resistance res] [-capacitance cap] [-corner corner] [-tech tech] [-redistribution_layer]` sets a resistance and a capacitance per unit length, with separate horizontal and vertical values.
  - `estimate_parasitics [-placement|-global_routing] [-spef_file filename]` estimates the net parasitics; `write_spef [-net_id net_id] [-nets nets] [-coordinates] filename` writes them.
  - `report_checks [-path_delay min|max|min_max] [-format full|end|summary|...] [-digits digits]` reports paths and their slack. The smoke test uses `-path_delay max -digits 3` and the default `full` format.
- Measured on the smoke test: both tools report a setup slack of 9.948 ns for one `sky130_fd_sc_hd__buf_1` with a 10 ns virtual clock and zero input and output delay.

## Revisit when

A newer OpenSTA or OpenROAD is needed for a command the pinned one lacks, or nixpkgs packages either at a version we can use.
