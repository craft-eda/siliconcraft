// A small sky130_fd_sc_hd design for the golden test of the timer: three flops, a small cone of
// gates, three inputs and two outputs, one clock.
module top (clk, a, b, c, y, z);
  input clk;
  input a;
  input b;
  input c;
  output y;
  output z;
  wire na, nb, nab, x1, x2, q1, q2, q3, m1, m2;

  sky130_fd_sc_hd__buf_1 u_ba (.A(a), .X(na));
  sky130_fd_sc_hd__inv_1 u_ib (.A(b), .Y(nb));
  sky130_fd_sc_hd__nand2_1 u_nand (.A(na), .B(nb), .Y(nab));
  sky130_fd_sc_hd__dfxtp_1 u_f1 (.CLK(clk), .D(nab), .Q(q1));
  sky130_fd_sc_hd__xor2_1 u_xor (.A(q1), .B(c), .X(x1));
  sky130_fd_sc_hd__nor2_1 u_nor (.A(x1), .B(q3), .Y(x2));
  sky130_fd_sc_hd__dfxtp_1 u_f2 (.CLK(clk), .D(x2), .Q(q2));
  sky130_fd_sc_hd__and2_1 u_and (.A(q2), .B(q1), .X(m1));
  sky130_fd_sc_hd__dfxtp_1 u_f3 (.CLK(clk), .D(m1), .Q(q3));
  sky130_fd_sc_hd__inv_2 u_iy (.A(m1), .Y(y));
  sky130_fd_sc_hd__buf_2 u_bz (.A(q3), .X(m2));
  sky130_fd_sc_hd__buf_1 u_bz2 (.A(m2), .X(z));
endmodule
