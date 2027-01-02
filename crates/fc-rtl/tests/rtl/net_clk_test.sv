// Two registers behind a test multiplexer on their clock, one of them on the falling edge.
module net_clk_test (input logic clk_i, input logic tck_i, input logic test_i, input logic d_i,
                     output logic q_o);
  logic ck, a_q, r_q;
  assign ck = test_i ? tck_i : clk_i;
  always_ff @(posedge ck) a_q <= d_i;
  always_ff @(negedge ck) r_q <= a_q;
  assign q_o = r_q;
endmodule
