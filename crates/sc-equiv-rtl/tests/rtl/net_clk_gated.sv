// Both edges of a gated clock, and a gate on its inverse.
module net_clk_gated (input logic clk_i, input logic en_i, input logic go_i, input logic d_i,
                      output logic a_o, output logic b_o, output logic c_o);
  logic en_q, go_q, ck, not_ck, nk;
  always_latch if (!clk_i) en_q <= en_i;
  assign ck = clk_i & en_q;
  assign not_ck = !ck;
  always_latch if (!not_ck) go_q <= go_i;
  assign nk = not_ck & go_q;
  always_ff @(posedge ck) a_o <= d_i;
  always_ff @(negedge ck) b_o <= a_o;
  always_ff @(posedge nk) c_o <= d_i;
endmodule
