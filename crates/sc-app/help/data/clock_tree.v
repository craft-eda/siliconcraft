// A flat netlist with a buffered clock tree of sky130_fd_sc_hd cells: clk drives one clock
// buffer, which drives two more, each with two registers.
module clock_tree (clk, d, q);
  input clk;
  input [3:0] d;
  output [3:0] q;
  wire c0, c1, c2;

  sky130_fd_sc_hd__clkbuf_4 cb0 (.A(clk), .X(c0));
  sky130_fd_sc_hd__clkbuf_4 cb1 (.A(c0), .X(c1));
  sky130_fd_sc_hd__clkbuf_4 cb2 (.A(c0), .X(c2));
  sky130_fd_sc_hd__dfxtp_1 f0 (.D(d[0]), .CLK(c1), .Q(q[0]));
  sky130_fd_sc_hd__dfxtp_1 f1 (.D(d[1]), .CLK(c1), .Q(q[1]));
  sky130_fd_sc_hd__dfxtp_1 f2 (.D(d[2]), .CLK(c2), .Q(q[2]));
  sky130_fd_sc_hd__dfxtp_1 f3 (.D(d[3]), .CLK(c2), .Q(q[3]));
endmodule
