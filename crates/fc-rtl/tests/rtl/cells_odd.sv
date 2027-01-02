// A flip-flop of a library whose `clear` and `preset` hold the stored value, which the model has no
// form for: the cell stays a black box.
module cells_odd (
  input logic clk_i,
  input logic d_i,
  input logic r_i,
  input logic s_i,
  output logic q_o
);
  FFN u_ff (.CLK(clk_i), .D(d_i), .RB(r_i), .SB(s_i), .Q(q_o));
endmodule
