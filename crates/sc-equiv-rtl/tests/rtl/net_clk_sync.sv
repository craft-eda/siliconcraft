// A register of one clock behind two flops of another one.
module net_clk_sync (input logic clk_a, input logic clk_b, input logic d_i, output logic q_o);
  logic src_q, s1_q, s2_q;
  always_ff @(posedge clk_a) src_q <= d_i;
  always_ff @(posedge clk_b) begin
    s1_q <= src_q;
    s2_q <= s1_q;
  end
  assign q_o = s2_q;
endmodule
