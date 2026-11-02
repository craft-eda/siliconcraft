// A delay in front of a statement is ignored.
module init_delay_stmt (input logic clk, input logic d, output logic q);
  always @(posedge clk) begin
    #1 q <= d;
  end
endmodule
