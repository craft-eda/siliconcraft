// A netlist of dc_reg that resolves the x of the stored low bit to 1, the complement of the
// value rail of gold, which holds 0 until the first clock with `s[0]` at 1: the register loads 1
// on every clock. The high bit is the constant 0, as in gold.
module dc_reg (clk_i, rst_ni, s, st, y_agree, y_x);
  input clk_i, rst_ni;
  input [1:0] s;
  output [1:0] st;
  output [3:0] y_agree, y_x;
  wire hi, lo, q0, q0n;
  sky130_fd_sc_hd__conb_1 t0 (.HI(hi), .LO(lo));
  sky130_fd_sc_hd__dfrtp_1 r0 (.CLK(clk_i), .D(hi), .RESET_B(rst_ni), .Q(q0));
  sky130_fd_sc_hd__inv_1 i0 (.A(q0), .Y(q0n));
  sky130_fd_sc_hd__buf_1 b0 (.A(q0), .X(st[0]));
  sky130_fd_sc_hd__buf_1 b1 (.A(lo), .X(st[1]));
  sky130_fd_sc_hd__buf_1 b2 (.A(lo), .X(y_agree[3]));
  sky130_fd_sc_hd__buf_1 b3 (.A(hi), .X(y_agree[2]));
  sky130_fd_sc_hd__buf_1 b4 (.A(hi), .X(y_agree[1]));
  sky130_fd_sc_hd__buf_1 b5 (.A(lo), .X(y_agree[0]));
  sky130_fd_sc_hd__buf_1 b6 (.A(hi), .X(y_x[3]));
  sky130_fd_sc_hd__buf_1 b7 (.A(q0), .X(y_x[2]));
  sky130_fd_sc_hd__buf_1 b8 (.A(q0n), .X(y_x[1]));
  sky130_fd_sc_hd__buf_1 b9 (.A(lo), .X(y_x[0]));
endmodule
