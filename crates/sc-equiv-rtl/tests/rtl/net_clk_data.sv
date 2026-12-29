// A clock that logic reads: at an output, by a register on the same clock and by one on another clock.
module net_clk_data (input logic clk_i, input logic clk_b, input logic rst_ni, input logic en_i,
                     input logic d_i, output logic pulse_o, output logic same_o, output logic other_o);
  assign pulse_o = clk_i & en_i;
  always_ff @(posedge clk_i or negedge rst_ni)
    if (!rst_ni) same_o <= 1'b0;
    else same_o <= d_i ^ clk_i;
  always_ff @(posedge clk_b or negedge rst_ni)
    if (!rst_ni) other_o <= 1'b0;
    else other_o <= !clk_i & d_i;
endmodule
