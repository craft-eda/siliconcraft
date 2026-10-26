// A flat netlist of 20 sky130_fd_sc_hd cells: a vector input and output and a
// tie cell.
module top (clk, d, q, y);
  input clk;
  input [3:0] d;
  output [3:0] q;
  output y;
  wire r0, r1, r2, r3;
  wire tie_hi, tie_lo;
  wire m0, m1, m2, m3, m4;
  wire e0, e1, e2, e3, e4;

  sky130_fd_sc_hd__buf_1 b0 (.A(d[0]), .X(r0));
  sky130_fd_sc_hd__buf_1 b1 (.A(d[1]), .X(r1));
  sky130_fd_sc_hd__buf_1 b2 (.A(d[2]), .X(r2));
  sky130_fd_sc_hd__buf_1 b3 (.A(d[3]), .X(r3));
  sky130_fd_sc_hd__dfxtp_1 f0 (.D(r0), .CLK(clk), .Q(q[0]));
  sky130_fd_sc_hd__dfxtp_1 f1 (.D(r1), .CLK(clk), .Q(q[1]));
  sky130_fd_sc_hd__dfxtp_1 f2 (.D(r2), .CLK(clk), .Q(q[2]));
  sky130_fd_sc_hd__dfxtp_1 f3 (.D(r3), .CLK(clk), .Q(q[3]));
  sky130_fd_sc_hd__conb_1 tie (.HI(tie_hi), .LO(tie_lo));
  sky130_fd_sc_hd__nor2_1 u_nor (.A(r0), .B(r1), .Y(m0));
  sky130_fd_sc_hd__and2_1 u_and (.A(r2), .B(r3), .X(m1));
  sky130_fd_sc_hd__mux2_1 u_mux (.A0(m0), .A1(m1), .S(tie_lo), .X(m2));
  sky130_fd_sc_hd__xor2_1 u_xor (.A(m2), .B(tie_hi), .X(m3));
  sky130_fd_sc_hd__a21oi_1 u_aoi (.A1(m0), .A2(m1), .B1(tie_hi), .Y(m4));
  sky130_fd_sc_hd__nand2_1 u_nand (.A(m3), .B(m4), .Y(y));
  sky130_fd_sc_hd__inv_1 i0 (.A(m2), .Y(e0));
  sky130_fd_sc_hd__inv_1 i1 (.A(m3), .Y(e1));
  sky130_fd_sc_hd__inv_1 i2 (.A(m4), .Y(e2));
  sky130_fd_sc_hd__inv_1 i3 (.A(q[1]), .Y(e3));
  sky130_fd_sc_hd__inv_1 i4 (.A(q[2]), .Y(e4));
endmodule
