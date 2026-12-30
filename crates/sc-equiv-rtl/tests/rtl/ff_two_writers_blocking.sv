// Two `always` blocks write a variable on one edge, one of them with a blocking assignment.
module ff_two_writers_blocking (
  input  logic       clk,
  input  logic       clk2,
  input  logic       a,
  input  logic       b,
  output logic       q
);
  always @(posedge clk) q <= a;
  always @(posedge clk) q = b;
endmodule
