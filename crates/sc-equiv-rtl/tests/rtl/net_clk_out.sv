// Clocks at output ports: the clock, its inverse and a gated clock in a vector beside data. The enable of the gate
// comes from a register.
module net_clk_out (input logic clk_i, input logic rst_ni, input logic en_i, input logic d_i,
                    output logic [3:0] clk_o, output logic q_o);
  logic en_q, latch_q, r_q;
  always_ff @(posedge clk_i or negedge rst_ni)
    if (!rst_ni) en_q <= 1'b0;
    else en_q <= en_i;
  always_latch if (!clk_i) latch_q = en_q;
  assign clk_o = {d_i, clk_i & latch_q, ~clk_i, clk_i};
  always_ff @(posedge clk_o[2]) r_q <= d_i;
  assign q_o = r_q;
endmodule
