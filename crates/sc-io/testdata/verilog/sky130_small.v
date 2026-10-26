// A small netlist of sky130_fd_sc_hd cells: two modules, a vector port, constant ties and an
// escaped name.
module stage (a, b, y);
  input a;
  input b;
  output y;
  wire n;
  sky130_fd_sc_hd__nand2_1 u_n (.A(a), .B(b), .Y(n));
  sky130_fd_sc_hd__inv_1 u_i (.A(n), .Y(y));
endmodule

module top (clk, d, q, y);
  input clk;
  input [3:0] d;
  output [3:0] q;
  output y;
  wire [3:0] r;
  wire tie_hi, tie_lo;
  wire m0, m1, m2, m3, m4, s1, last;
  wire \data.esc[x] ;

  sky130_fd_sc_hd__buf_1 b0 (.A(d[0]), .X(r[0]));
  sky130_fd_sc_hd__buf_1 b1 (.A(d[1]), .X(r[1]));
  sky130_fd_sc_hd__buf_1 b2 (.A(d[2]), .X(r[2]));
  sky130_fd_sc_hd__buf_1 b3 (.A(d[3]), .X(r[3]));
  sky130_fd_sc_hd__dfxtp_1 f0 (.D(r[0]), .CLK(clk), .Q(q[0]));
  sky130_fd_sc_hd__dfxtp_1 f1 (.D(r[1]), .CLK(clk), .Q(q[1]));
  sky130_fd_sc_hd__dfxtp_1 f2 (.D(r[2]), .CLK(clk), .Q(q[2]));
  sky130_fd_sc_hd__dfxtp_1 f3 (.D(r[3]), .CLK(clk), .Q(q[3]));
  sky130_fd_sc_hd__conb_1 tie (.HI(tie_hi), .LO(tie_lo));
  sky130_fd_sc_hd__nor2_1 u_nor (.A(r[0]), .B(r[1]), .Y(m0));
  sky130_fd_sc_hd__and2_1 u_and (.A(r[2]), .B(r[3]), .X(m1));
  sky130_fd_sc_hd__mux2_1 u_mux (.A0(m0), .A1(m1), .S(tie_lo), .X(m2));
  sky130_fd_sc_hd__xor2_1 u_xor (.A(m2), .B(1'b1), .X(m3));
  sky130_fd_sc_hd__a21oi_1 u_aoi (.A1(m0), .A2(m1), .B1(tie_hi), .Y(m4));
  sky130_fd_sc_hd__inv_1 \u$esc[0]  (.A(m2), .Y(\data.esc[x] ));
  stage u_stage0 (.a(m3), .b(m4), .y(y));
  stage u_stage1 (.a(m4), .b(\data.esc[x] ), .y(s1));
  sky130_fd_sc_hd__inv_1 u_last (.A(s1), .Y(last));
endmodule
