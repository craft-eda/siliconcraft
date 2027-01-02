// A delay inside an assignment is ignored.
module init_delay_intra (input logic clk, input logic d, output logic q);
  always_ff @(posedge clk) q <= #1 d;
endmodule
