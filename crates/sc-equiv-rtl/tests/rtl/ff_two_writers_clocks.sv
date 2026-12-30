// Two `always` blocks write a variable on the edges of two clocks.
module ff_two_writers_clocks (
  input  logic       clk,
  input  logic       clk2,
  input  logic       a,
  input  logic       b,
  output logic       q
);
  always @(posedge clk) q <= a;
  always @(posedge clk2) q <= b;
endmodule
