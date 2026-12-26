// A register with an asynchronous reset, whose only reader is masked by the same reset.
module net_rst_pulse (input logic clk_i, input logic rst_ni, input logic d_i, output logic q_o);
  logic r_q;
  always_ff @(posedge clk_i or negedge rst_ni)
    if (!rst_ni) r_q <= 1'b0;
    else r_q <= d_i;
  assign q_o = r_q & rst_ni;
endmodule
