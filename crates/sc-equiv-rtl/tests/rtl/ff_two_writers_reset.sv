// Two `always` blocks write a variable on one edge, one of them with an asynchronous reset.
module ff_two_writers_reset (
  input  logic       clk,
  input  logic       clk2,
  input  logic       a,
  input  logic       b,
  output logic       q
);
  always @(posedge clk) q <= a;
  always @(posedge clk or posedge clk2) if (clk2) q <= 1'b0; else q <= b;
endmodule
