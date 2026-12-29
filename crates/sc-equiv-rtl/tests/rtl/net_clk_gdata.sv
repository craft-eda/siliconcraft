// A gated clock that a register on its own clock reads, and an output.
module net_clk_gdata (input logic clk_i, input logic clk_b, input logic en_i, input logic d_i,
                      output logic q_o, output logic r_o, output logic p_o);
  logic en_q, ck;
  always_latch if (!clk_i) en_q <= en_i;
  assign ck = clk_i & en_q;
  always_ff @(posedge clk_i) q_o <= ck;
  always_ff @(posedge clk_b) r_o <= ck ^ d_i;
  assign p_o = ck | d_i;
endmodule
