// A two-domain gate-level netlist of sky130_fd_sc_hd cells for the power intent tests.
// The top is always on. The block u_sw (module sw_block) sits in a switched domain. Each output
// of u_sw has a hand-placed isolation cell in the top, and the output y0 also has a hand-placed
// level shifter before its isolation cell. The input sw_en controls the power switch. The cells are named so a UPF can point at them.
module sw_block (
  input clk,
  input d0,
  input d1,
  output y0,
  output y1
);
  wire n0, n1, q0, q1;

  sky130_fd_sc_hd__nand2_1 u_g0 (.A(d0), .B(d1), .Y(n0));
  sky130_fd_sc_hd__xor2_1 u_g1 (.A(d0), .B(q0), .X(n1));
  sky130_fd_sc_hd__dfxtp_1 u_ff0 (.CLK(clk), .D(n0), .Q(q0));
  sky130_fd_sc_hd__dfxtp_1 u_ff1 (.CLK(clk), .D(n1), .Q(q1));
  sky130_fd_sc_hd__inv_1 u_g2 (.A(q0), .Y(y0));
  sky130_fd_sc_hd__buf_1 u_g3 (.A(q1), .X(y1));
endmodule

module top (
  input clk,
  input in0,
  input in1,
  input iso_en_n,
  input sw_en,
  output out0,
  output out1
);
  wire a0, a1, sw_y0, sw_y1, iso_y0, iso_y1, ls_y0, n_out;

  // Always-on logic.
  sky130_fd_sc_hd__and2_1 u_in (.A(in0), .B(in1), .X(a0));
  sky130_fd_sc_hd__dfxtp_1 u_ff_in (.CLK(clk), .D(a0), .Q(a1));

  // The switched block.
  sw_block u_sw (.clk(clk), .d0(a1), .d1(in1), .y0(sw_y0), .y1(sw_y1));

  // A low-to-high level shifter on y0, before its isolation cell: it takes the 1.2 V signal
  // of u_sw. The output y1 has an isolation cell only.
  sky130_fd_sc_hd__lpflow_lsbuf_lh_isowell_4 u_ls_y0 (.A(sw_y0), .X(ls_y0));

  // Isolation cells on the outputs of u_sw (clamp to 0 while iso_en_n is low).
  sky130_fd_sc_hd__lpflow_inputiso0n_1 u_iso_y0 (.A(ls_y0), .SLEEP_B(iso_en_n), .X(iso_y0));
  sky130_fd_sc_hd__lpflow_inputiso0n_1 u_iso_y1 (.A(sw_y1), .SLEEP_B(iso_en_n), .X(iso_y1));

  // Always-on logic that reads the outputs of u_sw.
  sky130_fd_sc_hd__xor2_1 u_g_out (.A(iso_y0), .B(a1), .X(n_out));
  sky130_fd_sc_hd__dfxtp_1 u_ff_out0 (.CLK(clk), .D(n_out), .Q(out0));
  sky130_fd_sc_hd__dfxtp_1 u_ff_out1 (.CLK(clk), .D(iso_y1), .Q(out1));
endmodule
