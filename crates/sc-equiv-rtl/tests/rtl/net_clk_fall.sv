// A register with an enable on the falling edge.
module net_clk_fall (input logic clk_i, input logic rst_ni, input logic en_i, input logic d_i,
                     output logic q_o);
  logic r_q;
  always_ff @(negedge clk_i or negedge rst_ni)
    if (!rst_ni) r_q <= 1'b0;
    else if (en_i) r_q <= d_i;
  assign q_o = r_q;
endmodule
