# Two-domain test design

A small hierarchical gate-level netlist and its power intent, for tests of the Verilog reader
and the UPF reader. Both files are written for this repository.

- `top.v`: the module `top` (always on) and the module `sw_block`, instantiated as `u_sw`. Each
  part has a few flops and gates. In `top`, the cells `u_iso_y0` and `u_iso_y1` isolate the
  outputs `y0` and `y1` of `u_sw`, and the cell `u_ls_y0` shifts `y0` from low to high voltage before its isolation cell. The output `y1` has no shifter. The input `sw_en` controls the power switch.
- `top.upf`: IEEE Std 1801-2018 power intent (`upf_version 3.1`). It has the domains `PD_TOP` and
  `PD_SW`, their supply ports, nets and sets, a power switch for `PD_SW`, an isolation strategy
  and a level shifter strategy that name the hand-placed cells with `-instance`, and the power
  states of both domains.

All cells come from the sky130 high-density library (`sky130_fd_sc_hd`): `nand2_1`, `and2_1`,
`xor2_1`, `inv_1`, `buf_1`, `dfxtp_1`, the isolation cell `lpflow_inputiso0n_1` and the level
shifter `lpflow_lsbuf_lh_isowell_4`. That library has no power switch cell, so `top.v` has no
switch instance and the UPF defines the switch without `-instances`.

The Rust crate `craft-testdata` exposes the files as `TWO_DOMAIN_TOP_V` and `TWO_DOMAIN_TOP_UPF`.
