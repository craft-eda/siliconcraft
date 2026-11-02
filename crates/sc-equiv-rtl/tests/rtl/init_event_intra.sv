// An event control inside an assignment is refused.
module init_event_intra (input logic clk, input logic c, input logic d, output logic q);
  always @(posedge clk) q = @(posedge c) d;
endmodule
