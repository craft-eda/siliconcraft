// Clocks in one vector: two gated ones, the inverse of the clock, a gated inverse and a second clock, each with a
// register of its own.
module net_clk_vector_gate (input logic clk_i, input logic en_i, output logic clk_o);
  logic en_q;
  always_latch if (!clk_i) en_q = en_i;
  assign clk_o = clk_i & en_q;
endmodule

module net_clk_vector (input logic clk_i, input logic clk_b, input logic [2:0] en_i,
                       input logic [4:0] d_i, output logic [4:0] q_o);
  logic [4:0] clks;
  logic not_clk;
  assign not_clk = ~clk_i;
  net_clk_vector_gate g0 (.clk_i(clk_i), .en_i(en_i[0]), .clk_o(clks[0]));
  net_clk_vector_gate g1 (.clk_i(clk_i), .en_i(en_i[1]), .clk_o(clks[1]));
  net_clk_vector_gate g3 (.clk_i(not_clk), .en_i(en_i[2]), .clk_o(clks[3]));
  assign clks[2] = not_clk;
  assign clks[4] = clk_b;
  for (genvar k = 0; k < 5; k++) begin : gen_reg
    logic bit_q;
    always_ff @(posedge clks[k]) bit_q <= d_i[k];
    assign q_o[k] = bit_q;
  end
endmodule
