// A register on the falling edge between two on the rising edge of the same clock.
module net_clk_half (input logic clk_i, input logic rst_ni, input logic d_i, output logic q_o);
  logic first_q, half_q, last_q;
  always_ff @(posedge clk_i or negedge rst_ni)
    if (!rst_ni) first_q <= 1'b0;
    else first_q <= d_i;
  always_ff @(negedge clk_i or negedge rst_ni)
    if (!rst_ni) half_q <= 1'b0;
    else half_q <= first_q;
  always_ff @(posedge clk_i or negedge rst_ni)
    if (!rst_ni) last_q <= 1'b0;
    else last_q <= half_q ^ first_q;
  assign q_o = last_q;
endmodule
